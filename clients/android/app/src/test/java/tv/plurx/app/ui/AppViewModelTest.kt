package tv.plurx.app.ui

import java.io.IOException
import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.assertEquals
import org.junit.Test
import retrofit2.HttpException
import retrofit2.Response
import tv.plurx.app.data.HlsStart
import tv.plurx.app.data.Server
import tv.plurx.app.data.Session

class AppViewModelTest {
    @Test fun loginRehydratesNegotiatedCapabilitiesWithAutoOff() = runBlocking {
        val owner = Session.PlaybackAuthorization("http://lab.invalid", "owned-lab", 1)
        var protocol: String? = null
        var decoderContract: String? = null
        var auto = false
        val refreshed = refreshAuthenticatedServerInfo({ owner }, {
            Server(playback_display_aware_auto = false, display_aware_auto_protocol = "route-v1",
                decoder_compaction_contract = "measured-test-contract")
        }, { info ->
            protocol = info.display_aware_auto_protocol
            decoderContract = info.decoder_compaction_contract
            auto = info.playback_display_aware_auto
        })
        assertEquals(true, refreshed)
        assertEquals("route-v1", protocol)
        assertEquals("measured-test-contract", decoderContract)
        assertEquals(false, auto)
    }

    @Test fun delayedBootstrapCannotApplyAfterProfileOrCredentialChanges() = runBlocking {
        val original = Session.PlaybackAuthorization("http://lab-a.invalid", "owned-a", 1)
        for (replacement in listOf(
            Session.PlaybackAuthorization("http://lab-b.invalid", "owned-b", 2),
            Session.PlaybackAuthorization(original.origin, "new-owned-a", 2),
        )) {
            var owner = original
            var applied = false
            val refreshed = refreshAuthenticatedServerInfo({ owner }, {
                owner = replacement
                Server(display_aware_auto_protocol = "route-v1")
            }, { applied = true })
            assertEquals(false, refreshed)
            assertEquals(false, applied)
            assertEquals(replacement, owner)
        }
    }

    @Test fun unavailableBootstrapKeepsTheAuthenticatedProfile() = runBlocking {
        val owner = Session.PlaybackAuthorization("http://lab.invalid", "owned-lab", 1)
        var applied = false
        val refreshed = refreshAuthenticatedServerInfo({ owner }, { throw IOException("owned lab unavailable") },
            { applied = true })
        assertEquals(false, refreshed)
        assertEquals(false, applied)
        assertEquals("owned-lab", owner.token)
    }

    @Test
    fun liveRecoveryPresentationIsAPlayableHlsSession() {
        val recovery = HlsStart(
            session_id = "recovery",
            playlist_url = "/hls/recovery/index.m3u8",
            vod = false,
        )

        assertEquals(false, acceptHlsSessionPresentation(recovery).vod)
    }

    @Test
    fun onlyTheResumeControlAuthorizesAStoppedOfflineTransfer() {
        assertEquals(false, OfflineResumeTrigger.Lifecycle.explicitUserAction)
        assertEquals(true, OfflineResumeTrigger.UserControl.explicitUserAction)
    }

    @Test
    fun offlineNetworkRecoveryCommitsBeforeAsyncPreferencesPublish() {
        val order = mutableListOf<String>()
        applyOfflineNetworkChange(
            persistRecovery = { order += "recovery" },
            publishPreferences = { order += "preferences" },
        )
        assertEquals(listOf("recovery", "preferences"), order)
    }

    @Test
    fun manualOriginsUseThePlurxPortWhenHttpHasNone() {
        assertEquals("http://10.42.1.20:32400", normalizeOrigin("10.42.1.20"))
        assertEquals("http://media-box:32400", normalizeOrigin("media-box"))
        assertEquals("http://media-box:32400", normalizeOrigin("http://media-box"))
    }

    @Test
    fun manualOriginsPreserveExplicitPortsAndHttpsDefaults() {
        assertEquals("http://media-box:32500", normalizeOrigin("media-box:32500"))
        assertEquals("https://media.example.test", normalizeOrigin("https://media.example.test/"))
        assertEquals("", normalizeOrigin("   "))
    }

    @Test
    fun qrCodesAcceptServerAddressesAndRejectUnrelatedPayloads() {
        assertEquals(
            "http://10.42.4.10:32400",
            connectionOriginFromQr("http://10.42.4.10:32400/"),
        )
        assertEquals(
            "http://media-box:32400",
            connectionOriginFromQr(
                "plurx://connect?origin=http%3A%2F%2Fmedia-box%3A32400",
            ),
        )
        assertEquals(null, connectionOriginFromQr("https://example.com/not-a-server-page"))
        assertEquals(null, connectionOriginFromQr("wifi password"))
    }

    @Test
    fun aSignInQrOnTheConnectScreenGivesItsServerAddress() {
        assertEquals(
            "http://10.42.4.10:32400",
            connectionOriginFromQr("http://10.42.4.10:32400/#/link-device?code=K7QM2XRD&server=abc"),
        )
        assertEquals(
            "https://media.example.test",
            connectionOriginFromQr("https://media.example.test/#/link-device?code=K7QM2XRD&server=abc"),
        )
        // A page served on port 80 must not be moved to 32400 on connect.
        val plain = connectionOriginFromQr("http://media-box/#/link-device?code=K7QM2XRD&server=abc")
        assertEquals("http://media-box:80", plain)
        assertEquals("http://media-box:80", normalizeOrigin(plain!!))
    }

    @Test
    fun savedServerIdentityMatchesExactlyAndMigratesLegacyBonjourHosts() {
        val instanceId = "4f2cfb82-9162-4be0-a8bb-0123456789ab"
        assertEquals(true, matchesSavedServer(instanceId, instanceId, "http://old:32400"))
        assertEquals(
            true,
            matchesSavedServer(
                instanceId,
                null,
                "http://plurx-4f2cfb829162.local:32400",
            ),
        )
        assertEquals(
            false,
            matchesSavedServer(
                "different-server",
                instanceId,
                "http://plurx-4f2cfb829162.local:32400",
            ),
        )
    }

    @Test
    fun savedSessionRetriesWhenTvNetworkingIsStillWaking() = runBlocking {
        var calls = 0

        val result = validateSavedSession(
            waitBeforeRetry = {},
            request = {
                calls++
                if (calls == 1) throw IOException("network is not ready")
                "paul"
            },
        )

        assertEquals(SavedSessionValidation.Authenticated("paul"), result)
        assertEquals(2, calls)
    }

    @Test
    fun unavailableServerNeverInvalidatesSavedCredentials() = runBlocking {
        val result = validateSavedSession(
            attempts = 2,
            waitBeforeRetry = {},
            request = { throw IOException("server is waking") },
        )

        assertEquals(SavedSessionValidation.ServerUnavailable, result)
    }

    @Test
    fun explicitUnauthorizedResponseRequiresLoginWithoutRetrying() = runBlocking {
        var calls = 0

        val result = validateSavedSession(
            waitBeforeRetry = {},
            request = {
                calls++
                val body = "{}".toResponseBody("application/json".toMediaType())
                throw HttpException(Response.error<Unit>(401, body))
            },
        )

        assertEquals(SavedSessionValidation.InvalidToken, result)
        assertEquals(1, calls)
    }

    @Test
    fun idleExpiredSignInCarriesTheServersReasonToTheLoginScreen() = runBlocking {
        var calls = 0

        val result = validateSavedSession(
            waitBeforeRetry = {},
            request = {
                calls++
                val body = (
                    """{"code":"session_expired","message":"Signed out after 90 days """ +
                        """of inactivity. Sign in again to continue.","idle_days":90}"""
                    ).toResponseBody("application/json".toMediaType())
                throw HttpException(Response.error<Unit>(401, body))
            },
        )

        assertEquals(
            SavedSessionValidation.Expired(
                "Signed out after 90 days of inactivity. Sign in again to continue.",
            ),
            result,
        )
        assertEquals(1, calls)
    }

    @Test
    fun onlyAnUnauthorizedSessionExpiredCountsAsAnIdleExpiry() {
        fun refusal(status: Int, body: String) = HttpException(
            Response.error<Unit>(status, body.toResponseBody("application/json".toMediaType())),
        )
        val expired = """{"code":"session_expired","message":"Signed out after 1 day of inactivity."}"""

        assertEquals(
            SavedSessionValidation.Expired("Signed out after 1 day of inactivity."),
            sessionExpiry(refusal(401, expired)),
        )
        assertEquals(null, sessionExpiry(refusal(403, expired)))
        assertEquals(null, sessionExpiry(refusal(401, """{"error":"authentication required"}""")))
        assertEquals(null, sessionExpiry(refusal(401, "not json")))
    }

    @Test
    fun anotherExplainedUnauthorizedStaysAnOrdinarySignOut() = runBlocking {
        val result = validateSavedSession(
            waitBeforeRetry = {},
            request = {
                val body = """{"code":"cluster_recovery_authorization_unavailable","message":"x"}"""
                    .toResponseBody("application/json".toMediaType())
                throw HttpException(Response.error<Unit>(401, body))
            },
        )

        assertEquals(SavedSessionValidation.InvalidToken, result)
    }
}
