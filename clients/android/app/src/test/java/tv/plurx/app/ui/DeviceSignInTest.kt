package tv.plurx.app.ui

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import retrofit2.HttpException
import retrofit2.Response
import tv.plurx.app.data.DeviceSignInClaim
import tv.plurx.app.data.DeviceSignInNearby
import tv.plurx.app.data.DeviceSignInNearbyList
import tv.plurx.app.data.DeviceSignInPoll
import tv.plurx.app.data.DeviceSignInStart
import tv.plurx.app.data.DeviceSignInStartReq
import tv.plurx.app.data.Net
import tv.plurx.app.data.User

class DeviceSignInTest {
    @Test fun codesNormalizeAndDisplayAsTwoGroups() {
        assertEquals("K7QM2XRD", DeviceSignInLink.normalizeCode(" k7qm-2xrd "))
        assertEquals("K7QM2XRD", DeviceSignInLink.normalizeCode("K7QM 2XRD"))
        assertEquals("K7QM-2XRD", DeviceSignInLink.displayCode("k7qm2xrd"))
        for (bad in listOf("", "K7QM2XR", "K7QM2XRDA", "K7QM2XR0", "K7QM2XR1", "K7QM2XRI", "K7QM2XRO", "K7QM_2XRD")) {
            assertNull(bad, DeviceSignInLink.normalizeCode(bad))
        }
    }

    @Test fun thePayloadRoundTrips() {
        val payload = DeviceSignInLink.payload("http://10.42.4.10:32400", "K7QM-2XRD", "4f2cfb82-9162")
        assertEquals("http://10.42.4.10:32400/#/link-device?code=K7QM2XRD&server=4f2cfb82-9162", payload)
        assertEquals(
            DeviceSignInLink.Parsed("http://10.42.4.10:32400", "K7QM2XRD", "4f2cfb82-9162"),
            DeviceSignInLink.parse(payload),
        )
    }

    @Test fun unrelatedPayloadsDoNotParse() {
        for (payload in listOf(
            "wifi password",
            "http://media-box:32400",
            "http://media-box:32400/#/link-device?code=K7QM2XRD",
            "http://media-box:32400/#/link-device?server=abc",
            "http://media-box:32400/#/link-device?code=SHORT&server=abc",
            "http://media-box:32400/#/item/4",
            "http://media-box:32400/other#/link-device?code=K7QM2XRD&server=abc",
            "http://user@media-box/#/link-device?code=K7QM2XRD&server=abc",
            "plurx://media-box/#/link-device?code=K7QM2XRD&server=abc",
        )) assertNull(payload, DeviceSignInLink.parse(payload))
    }

    @Test fun anotherServersCodeIsNotClaimed() {
        val payload = DeviceSignInLink.payload("http://media-box:32400", "K7QM2XRD", "ABC")
        assertEquals(DeviceSignInScan.Claim("K7QM2XRD"), checkDeviceSignInScan(payload, "abc"))
        for (mine in listOf("other", null)) assertEquals(
            DeviceSignInScan.Refused("This code is for a different server"),
            checkDeviceSignInScan(payload, mine),
        )
    }

    private class Run(vararg answers: Any) {
        val shown = mutableListOf<DeviceSignInState>()
        var starts = 0
        val waits = mutableListOf<Long>()
        var kept: PendingDeviceSignIn? = null
        private val queue = ArrayDeque(answers.toList())
        private var clock = 0L

        fun pending(code: String) = PendingDeviceSignIn("http://lab.invalid", "id", code, "secret", 300_000, 2_000, null)

        fun await(resume: PendingDeviceSignIn? = null, startFailures: List<Exception> = emptyList()) = runBlocking {
            val failures = ArrayDeque(startFailures)
            awaitDeviceSignIn(
                resume = resume,
                start = { failures.removeFirstOrNull()?.let { throw it }; pending("CODE${++starts}") },
                poll = {
                    when (val next = queue.removeFirst()) {
                        is Exception -> throw next
                        else -> next as DeviceSignInPoll
                    }
                },
                keep = { kept = it },
                show = { shown += it },
                now = { clock },
                wait = { waits += it; clock += it },
            )
        }
    }

    private fun refused(code: Int) = HttpException(Response.error<Unit>(code, "".toResponseBody(null)))

    @Test fun approvalReturnsTheSignInAfterScanningAndABlip() {
        val run = Run(
            DeviceSignInPoll("pending"),
            IOException("blip"),
            DeviceSignInPoll("scanned"),
            DeviceSignInPoll("approved", token = "t", user = User(7, "paul")),
        )
        val signedIn = run.await()
        assertEquals("t", signedIn?.token)
        assertEquals(7L, signedIn?.user?.id)
        assertEquals(true, (run.shown.last() as DeviceSignInState.Waiting).scanned)
        assertEquals(1, run.starts)
        assertNull(run.kept)
    }

    @Test fun anExpiredRequestIsReplacedAndADenialStops() {
        val run = Run(DeviceSignInPoll("expired"), DeviceSignInPoll("denied"))
        assertNull(run.await())
        assertEquals(2, run.starts)
        assertEquals(DeviceSignInState.Denied, run.shown.last())
    }

    @Test fun aServerWithoutTheRouteHidesThePanel() {
        val run = Run()
        assertNull(run.await(startFailures = listOf(refused(404))))
        assertEquals(listOf<DeviceSignInState>(DeviceSignInState.Hidden), run.shown)
        assertEquals(emptyList<Long>(), run.waits)
    }

    @Test fun aThrottledOrUnreachableStartIsRetriedWithBackoff() {
        val run = Run(DeviceSignInPoll("denied"))
        assertNull(run.await(startFailures = listOf(refused(429), IOException("down"), refused(503))))
        assertEquals(listOf(30_000L, 60_000L, 60_000L, 2_000L), run.waits)
        assertEquals(List(3) { DeviceSignInState.Retrying }, run.shown.take(3))
        assertEquals(DeviceSignInState.Denied, run.shown.last())
    }

    @Test fun aPollThatNoLongerKnowsTheRequestStartsANewOne() {
        val run = Run(refused(404), DeviceSignInPoll("denied"))
        assertNull(run.await())
        assertEquals(2, run.starts)
        assertEquals(DeviceSignInState.Denied, run.shown.last())
    }

    @Test fun anAnswerOvertakenByAnotherSignInIsDropped() = runBlocking {
        val signIns = AuthGeneration()
        assertEquals("kept", signIns.fence { "kept" })
        assertNull(signIns.fence { signIns.advance(); "late success" })
        assertNull(signIns.fence<String> { signIns.advance(); throw IOException("late failure") })
        assertEquals(true, runCatching { signIns.fence<String> { throw IOException("current") } }.isFailure)
    }

    @Test fun aClaimAbandonedBeforeItsAnswerIsDeclined() = runBlocking {
        val scope = CoroutineScope(coroutineContext + SupervisorJob())
        val answer = CompletableDeferred<DeviceSignInClaim>()
        val denied = CompletableDeferred<String>()
        val caller = launch(start = CoroutineStart.UNDISPATCHED) {
            claimOrDeny(scope, { answer.await() }, { denied.complete(it) })
        }
        caller.cancel()
        answer.complete(DeviceSignInClaim(id = "claimed"))
        assertEquals("claimed", withTimeout(5_000) { denied.await() })
        scope.cancel()
    }

    @Test fun aClaimWithoutADeviceLabelDecodes() {
        val claim = Net.json.decodeFromString<DeviceSignInClaim>(
            """{"id":"a","device":null,"address":"192.168.1.40","same_network":true,"expires_in":212}""",
        )
        assertNull(claim.device)
        assertEquals("192.168.1.40", claim.address)
    }

    @Test fun aLiveRequestIsResumedInsteadOfStartedAgain() {
        val run = Run(DeviceSignInPoll("denied"))
        run.await(resume = run.pending("HELD"))
        assertEquals(0, run.starts)
        assertEquals("HELD", (run.shown.first() as DeviceSignInState.Waiting).code)
    }

    @Test fun claimRefusalsReadAsPlainSentences() {
        assertEquals(true, deviceSignInError(refused(404)).startsWith("That code isn't waiting"))
        assertEquals(true, deviceSignInError(refused(429)).startsWith("Too many wrong codes"))
        assertEquals(true, deviceSignInError(refused(410)).contains("expired"))
        assertEquals(true, deviceSignInError(IOException("x")).startsWith("Couldn't reach"))
    }

    @Test fun aStartAsksForTheNearbyPromptAndTheNumberIsOptional() {
        assertEquals(
            """{"device":"Android","nearby":true}""",
            Net.json.encodeToString(DeviceSignInStartReq.serializer(), DeviceSignInStartReq("Android", nearby = true)),
        )
        val body = """{"id":"a","code":"K7QM-2XRD","secret":"s","expires_in":300,"interval":2"""
        assertEquals(47, Net.json.decodeFromString<DeviceSignInStart>("$body,\"match\":47}").match)
        assertNull(Net.json.decodeFromString<DeviceSignInStart>("$body}").match)
    }

    @Test fun theShownNumberFollowsTheRequest() {
        val run = Run(DeviceSignInPoll("scanned"), DeviceSignInPoll("denied"))
        run.await(resume = run.pending("HELD").copy(match = 47))
        assertEquals(listOf(47, 47), run.shown.filterIsInstance<DeviceSignInState.Waiting>().map { it.match })
    }

    @Test fun theNearbyListingDecodes() {
        val listing = Net.json.decodeFromString<DeviceSignInNearbyList>(
            """{"requests":[{"id":"a","device":"Apple TV","expires_in":200,"choices":[12,47,83]}],"poll_after":10}""",
        )
        assertEquals(10L, listing.poll_after)
        assertEquals(listOf(12, 47, 83), listing.requests.single().choices)
        assertEquals("Apple TV", listing.requests.single().device)
        assertNull(Net.json.decodeFromString<DeviceSignInNearbyList>("""{"requests":[],"poll_after":null}""").poll_after)
    }

    private fun nearbyRequest(id: String) = DeviceSignInNearby(id, "Apple TV", 200, listOf(12, 47, 83))

    private fun offeredId(nearby: NearbySignIn) = (nearby.state.value as? NearbySignInState.Offer)?.request?.id

    @Test fun notMeMutesForTenMinutesAndNoLonger() {
        var clock = 1_000_000L
        val nearby = NearbySignIn(AuthGeneration()) { clock }
        nearby.offer(listOf(nearbyRequest("a")))
        assertEquals(clock + NEARBY_MUTE_MS, nearby.notMe())
        clock += NEARBY_MUTE_MS - 1
        nearby.offer(listOf(nearbyRequest("b")))
        assertNull(offeredId(nearby))
        clock += 1
        nearby.offer(listOf(nearbyRequest("b")))
        assertEquals("b", offeredId(nearby))
        // A stored time further out than one mute is a clock that moved.
        assertEquals(0L, nearbyMuteRemaining(clock + NEARBY_MUTE_MS + 1, clock))
    }

    @Test fun aWrongNumberIsSaidAndThatRequestIsNotOfferedAgain() = runBlocking {
        val nearby = NearbySignIn(AuthGeneration()) { 0L }
        val both = listOf(nearbyRequest("a"), nearbyRequest("b"))
        nearby.offer(both)
        var during: NearbySignInState? = null
        nearby.pick(12, { _, _ -> throw refused(409) }, { during = nearby.state.value })
        assertEquals(NearbySignInState.WrongNumber, during)
        // The next listed request follows the message, without a new listing.
        assertEquals("b", offeredId(nearby))
        nearby.offer(both)
        assertEquals("b", offeredId(nearby))
        nearby.pick(12, { _, _ -> throw refused(409) }, {})
        assertEquals(NearbySignInState.Hidden, nearby.state.value)
    }

    @Test fun notMeRetiresOneRequestAndMutesOnlyWhenNoneIsLeft() {
        var clock = 1_000_000L
        val nearby = NearbySignIn(AuthGeneration()) { clock }
        val both = listOf(nearbyRequest("a"), nearbyRequest("b"))
        nearby.offer(both)
        assertNull(nearby.notMe())
        assertEquals("b", offeredId(nearby))
        assertEquals(0L, nearby.mutedForMs())
        assertEquals(clock + NEARBY_MUTE_MS, nearby.notMe())
        assertEquals(NearbySignInState.Hidden, nearby.state.value)
        // After the mute, neither comes back; a new request does.
        clock += NEARBY_MUTE_MS
        nearby.offer(both)
        assertNull(offeredId(nearby))
        nearby.offer(both + nearbyRequest("c"))
        assertEquals("c", offeredId(nearby))
    }

    @Test fun theRightNumberOpensApprovalAndAListingLeavesItAlone() = runBlocking {
        val nearby = NearbySignIn(AuthGeneration()) { 0L }
        nearby.offer(listOf(nearbyRequest("a")))
        nearby.pick(47, { id, _ -> DeviceSignInClaim(id = id) }, {})
        nearby.offer(listOf(nearbyRequest("b")))
        assertEquals("a", (nearby.state.value as NearbySignInState.Approve).claim.id)
    }

    @Test fun aNearbyClaimOvertakenBySignOutIsDropped() = runBlocking {
        val signIns = AuthGeneration()
        val nearby = NearbySignIn(signIns) { 0L }
        nearby.offer(listOf(nearbyRequest("a")))
        nearby.pick(47, { id, _ -> signIns.advance(); nearby.reset(); DeviceSignInClaim(id = id) }, {})
        assertEquals(NearbySignInState.Hidden, nearby.state.value)
    }

    @Test fun nearbyPollingStopsWhenToldToAndKeepsGoingThroughABlip() = runBlocking {
        for (last in listOf<Any>(DeviceSignInNearbyList(), refused(401), refused(404))) {
            val answers = ArrayDeque(listOf<Any>(
                IOException("blip"),
                DeviceSignInNearbyList(listOf(nearbyRequest("a")), poll_after = 10),
                last,
            ))
            val waits = mutableListOf<Long>()
            var shown = emptyList<DeviceSignInNearby>()
            pollNearbySignIns(
                list = {
                    when (val next = answers.removeFirst()) {
                        is Exception -> throw next
                        else -> next as DeviceSignInNearbyList
                    }
                },
                mutedForMs = { 0L },
                show = { shown = it },
                wait = { waits += it },
            )
            assertEquals(listOf(30_000L, 10_000L), waits)
            assertTrue(answers.isEmpty())
            assertTrue(shown.isEmpty())
        }
    }

    @Test fun nothingIsAskedWhileMuted() = runBlocking {
        var muted = 5_000L
        val order = mutableListOf<String>()
        pollNearbySignIns(
            list = { order += "list"; DeviceSignInNearbyList() },
            mutedForMs = { muted },
            show = {},
            wait = { order += "wait $it"; muted = 0 },
        )
        assertEquals(listOf("wait 5000", "list"), order)
    }
}
