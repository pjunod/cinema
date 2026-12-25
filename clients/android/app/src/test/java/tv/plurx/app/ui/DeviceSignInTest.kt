package tv.plurx.app.ui

import java.io.IOException
import kotlinx.coroutines.runBlocking
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import retrofit2.HttpException
import retrofit2.Response
import tv.plurx.app.data.DeviceSignInPoll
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
        var kept: PendingDeviceSignIn? = null
        private val queue = ArrayDeque(answers.toList())
        private var clock = 0L

        fun pending(code: String) = PendingDeviceSignIn("http://lab.invalid", "id", code, "secret", 300_000, 2_000, null)

        fun await(resume: PendingDeviceSignIn? = null, startFailure: Exception? = null) = runBlocking {
            awaitDeviceSignIn(
                resume = resume,
                start = { startFailure?.let { throw it }; pending("CODE${++starts}") },
                poll = {
                    when (val next = queue.removeFirst()) {
                        is Exception -> throw next
                        else -> next as DeviceSignInPoll
                    }
                },
                keep = { kept = it },
                show = { shown += it },
                now = { clock },
                wait = { clock += it },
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

    @Test fun aServerThatCannotServeItHidesThePanel() {
        for (failure in listOf(refused(404), refused(429), IOException("down"))) {
            val run = Run()
            assertNull(run.await(startFailure = failure))
            assertEquals(listOf<DeviceSignInState>(DeviceSignInState.Hidden), run.shown)
        }
        val gone = Run(refused(404))
        assertNull(gone.await())
        assertEquals(DeviceSignInState.Hidden, gone.shown.last())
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
}
