package tv.plurx.app.data

import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.okhttp.OkHttpDataSource
import kotlinx.serialization.json.Json
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import retrofit2.Retrofit
import retrofit2.converter.kotlinx.serialization.asConverterFactory
import tv.plurx.app.BuildConfig
import java.util.concurrent.TimeUnit

/**
 * One shared OkHttpClient (adds the bearer token from [Session] to every
 * request for a node that satisfies the trust rule) drives Retrofit, Coil image loading, and Media3 playback — so
 * artwork and video streams authenticate exactly like the API.
 */
object Net {
    val json = Json {
        ignoreUnknownKeys = true
        explicitNulls = false
    }

    val client: OkHttpClient = authenticatedClient()

    /** Production keeps Android's suspend-aware monotonic clock. JVM HTTP
     * fixtures inject time without mocking networking or removing observers. */
    internal fun authenticatedClient(
        diagnosticMillis: () -> Long = android.os.SystemClock::elapsedRealtime,
    ): OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(20, TimeUnit.SECONDS)
        .readTimeout(60, TimeUnit.SECONDS)
        .apply {
            // D-03 M5 measures contention before deciding whether Coil needs
            // a separate dispatcher. Release networking remains uninstrumented.
            if (BuildConfig.DEBUG) eventListenerFactory(NetCallDiagnostics.factory())
        }
        // First, so that each attempt at another node binds its own token and
        // read-after receipt below.
        .addInterceptor(ClusterNodeInterceptor(attaches = true))
        .addInterceptor { chain ->
            val captured = Session.readAfterAuthorization()
            val token = captured.token
            val req = chain.request()
            // `/server` is public and identifies rediscovered candidates.
            // Never leak a saved bearer token while probing the LAN, nor to an
            // absolute artwork URL at a provider: only an origin that satisfies
            // the trust rule ([Session.nextMediaFailoverUrl]) receives it.
            val publicIdentityRequest = req.url.encodedPath == ClusterNodeInterceptor.PUBLIC_IDENTITY_PATH
            val origin = Session.originOf(req.url)
            val trusted = Session.mayReceiveToken(origin)
            if (token != null && !publicIdentityRequest && !trusted && Session.clusterId() != null && Session.isNode(origin)) {
                // It stopped being this cluster since it was admitted above. Its
                // refusal of an anonymous request must not read as a sign-out.
                throw NodeNotVerifiedException(origin)
            }
            val out = if (token != null && !publicIdentityRequest && trusted) {
                req.newBuilder().header("Authorization", "Bearer $token")
                    .tag(ReadAfterAuthorization::class.java,
                        captured).build()
            } else {
                req
            }
            val authorization = Session.playbackAuthorization()
            val started = diagnosticMillis()
            val path = out.url.encodedPath
            val route = when { path.startsWith("/api/v1/auth/") -> "auth"; path.startsWith("/api/v1/diagnostics/") -> "diagnostics"; path.contains("/sessions") || path.endsWith("/decision") -> "playback"; else -> "browse" }
            fun observe(status: Int, failure: String? = null) {
                if (authorization.generation != Session.playbackAuthorization().generation || authorization.token != token) return
                val facts = mutableMapOf("route" to kotlinx.serialization.json.JsonPrimitive(route), "method" to kotlinx.serialization.json.JsonPrimitive(out.method), "status" to kotlinx.serialization.json.JsonPrimitive(status), "duration_ms" to kotlinx.serialization.json.JsonPrimitive((diagnosticMillis()-started).coerceIn(0,604800000)))
                if (failure != null) facts["failure"] = kotlinx.serialization.json.JsonPrimitive(failure)
                tv.plurx.app.diagnostics.DiagnosticRuntime.record("network","request",facts,authorization.generation)
            }
            try { chain.proceed(out).also { observe(it.code) } } catch (error: java.io.IOException) { observe(0,"network"); throw error }
        }
        .addInterceptor(ReadAfterNetworking.interceptor)
        .addNetworkInterceptor(ReadAfterNetworking.interceptor.redirectGuard)
        .build()

    /** Capability URLs already carry their narrow authority. Adding the
     * account bearer would widen that authority and expose it to a surface
     * that deliberately does not need it. */
    val capabilityClient: OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(20, TimeUnit.SECONDS)
        .readTimeout(60, TimeUnit.SECONDS)
        .followRedirects(false)
        .followSslRedirects(false)
        .build()

    /** For callers that set the account bearer themselves: the same transport,
     * with that bearer held to the trust rule and following the session. */
    val accountClient: OkHttpClient = capabilityClient.newBuilder()
        .addInterceptor(ClusterNodeInterceptor(attaches = false))
        .build()

    /** Asking a node whether it is there. No token and no interceptor, and
     * short, because the caller has other nodes to ask. */
    private val probeClient: OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(4, TimeUnit.SECONDS)
        .readTimeout(4, TimeUnit.SECONDS)
        .callTimeout(4, TimeUnit.SECONDS)
        .followRedirects(false)
        .followSslRedirects(false)
        .build()

    /** What an origin's public identity endpoint says, or null when it did not
     * answer. Blocks; the answer is not proof until [Session.recordProof]. */
    internal fun probeServer(origin: String): Server? = runCatching {
        val request = Request.Builder().url(origin + ClusterNodeInterceptor.PUBLIC_IDENTITY_PATH).build()
        probeClient.newCall(request).execute().use { response ->
            if (!response.isSuccessful) null
            else json.decodeFromString<Server>(response.peekBody(1_048_576).string())
        }
    }.getOrNull()

    /** Bind background work to the profile that created it. The app-wide
     * client intentionally follows [Session], but a transfer can outlive a
     * screen and must never inherit the next signed-in profile's bearer. */
    fun profileClient(token: String): OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(20, TimeUnit.SECONDS)
        .readTimeout(60, TimeUnit.SECONDS)
        .followRedirects(false)
        .followSslRedirects(false)
        .addInterceptor { chain ->
            chain.proceed(
                chain.request().newBuilder()
                    .header("Authorization", "Bearer $token")
                    .build(),
            )
        }
        .addInterceptor(ClusterNodeInterceptor(attaches = false))
        .build()

    /** Opt in only clients that already captured and fence the full account
     * generation. Ordinary background profile/capability clients stay opaque;
     * this never replaces their bearer or adopts a later login. */
    internal fun capturedReceiptClient(auth: Session.PlaybackAuthorization, transport: OkHttpClient): OkHttpClient =
        transport.newBuilder().apply {
            // Wrap existing interceptors as well: a test/cache interceptor
            // may answer without reaching the network or later interceptors.
            // Outermost, so that the receipt below is bound to the node that is
            // really asked.
            interceptors().add(0, ClusterNodeInterceptor(attaches = false))
            interceptors().add(1, okhttp3.Interceptor { chain ->
                val original = chain.request()
                val current = Session.readAfterAuthorization()
                // The same sign-in, wherever it is served now.
                val captured = if (current.generation == auth.generation && current.token == auth.token) current
                else ReadAfterAuthorization(auth.origin, auth.token, auth.generation)
                chain.proceed(original.newBuilder().tag(ReadAfterAuthorization::class.java, captured).build())
            })
            interceptors().add(2, ReadAfterNetworking.interceptor)
            addNetworkInterceptor(ReadAfterNetworking.interceptor.redirectGuard)
        }.build()

    private val contentType = "application/json".toMediaType()

    /** Build an API bound to a server origin (`http://host:32400`). */
    fun api(origin: String): PlurxApi =
        api(origin, client)

    fun api(origin: String, httpClient: OkHttpClient): PlurxApi =
        Retrofit.Builder()
            .baseUrl("$origin/api/v1/")
            .client(httpClient)
            .addConverterFactory(json.asConverterFactory(contentType))
            .build()
            .create(PlurxApi::class.java)

    /** Media3 HTTP data source that carries the same auth header. */
    @UnstableApi
    fun dataSourceFactory(): OkHttpDataSource.Factory =
        OkHttpDataSource.Factory(client)
}
