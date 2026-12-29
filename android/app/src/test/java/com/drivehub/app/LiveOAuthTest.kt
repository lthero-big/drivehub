package com.drivehub.app

import com.drivehub.app.core.*
import com.drivehub.app.data.*
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.*
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.nio.ByteBuffer
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Google and GitHub login, 2FA, linking and unlinking with the real [ApiClient] and [OAuthFlows]
 * against a live server. The provider is a mock on DRIVEHUB_TEST_OAUTH_PORT (setup in
 * docs/android.md); the browser is an HTTP client with cookies. Skipped when that is not set.
 */
class LiveOAuthTest {
    private val base = System.getenv("DRIVEHUB_TEST_BASE").orEmpty()
    private val port = System.getenv("DRIVEHUB_TEST_OAUTH_PORT")?.toIntOrNull()
    private val pw = System.getenv("DRIVEHUB_TEST_PW").orEmpty()
    private val api by lazy { ApiClient(base, LiveServerTest.BuildConfigStub.VERSION, 1) }
    private val flows = OAuthFlows(object : OAuthStorage { override var oauthFlow: String? = null; override var totpTicket: String? = null })

    private val mock = object : Dispatcher() {
        var deny = false
        override fun dispatch(request: RecordedRequest): MockResponse {
            val u = request.requestUrl!!
            return when (u.encodedPath) {
                "/auth" -> MockResponse().setResponseCode(302).setHeader(
                    "Location",
                    u.queryParameter("redirect_uri")!!.toHttpUrl().newBuilder()
                        .addQueryParameter(if (deny) "error" else "code", if (deny) "access_denied" else "ok")
                        .addQueryParameter("state", u.queryParameter("state")).build(),
                )
                "/token" -> MockResponse().setBody("""{"access_token":"at"}""")
                "/user" -> MockResponse().setBody("""{"id":7,"email":"ext@example.com"}""")
                else -> MockResponse().setBody("""[{"email":"ext@example.com","primary":true,"verified":true}]""")
            }
        }
    }

    /** Follows redirects like a browser until the link that Android would hand to the app. */
    private fun browse(start: String): OAuthCallback {
        val jar = object : CookieJar {
            val all = mutableListOf<Cookie>()
            override fun saveFromResponse(url: HttpUrl, cookies: List<Cookie>) { all += cookies }
            override fun loadForRequest(url: HttpUrl) = all.filter { it.matches(url) }
        }
        val http = OkHttpClient.Builder().followRedirects(false).cookieJar(jar).build()
        var at = start
        repeat(6) {
            at = http.newCall(Request.Builder().url(at).build()).execute().use { r ->
                r.header("Location") ?: error("HTTP ${r.code} instead of a redirect")
            }
            if (at.startsWith("drivehub:")) return OAuthCallback.parse(at)!!
        }
        error("no callback")
    }

    private fun take(cb: OAuthCallback) = (flows.take(cb.state, api.base.toString()) as OAuthFlows.Taken.Ok).flow
    private fun login(p: String): Pair<OAuthCallback, OAuthFlow> =
        browse(api.oauthStartUrl(flows.begin(p, api.base.toString(), false))).let { it to take(it) }
    private fun codeOf(block: () -> Unit) = (runCatching(block).exceptionOrNull() as? ApiException)?.code

    private fun post(path: String, body: String) = OkHttpClient().newCall(
        Request.Builder().url(api.base.resolve(path)!!).header("Authorization", api.authHeader()!!)
            .post(body.toRequestBody("application/json".toMediaType())).build(),
    ).execute().use { r -> assertEquals(200, r.code); AppJson.parseToJsonElement(r.body!!.string()).jsonObject }

    private fun totp(secret: String): String {
        val bits = secret.map { "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(it).toString(2).padStart(5, '0') }.joinToString("")
        val key = bits.chunked(8).filter { it.length == 8 }.map { it.toInt(2).toByte() }.toByteArray()
        val h = Mac.getInstance("HmacSHA1").apply { init(SecretKeySpec(key, "HmacSHA1")) }
            .doFinal(ByteBuffer.allocate(8).putLong(System.currentTimeMillis() / 30_000).array())
        val v = ByteBuffer.wrap(h, h.last().toInt() and 15, 4).int and 0x7fffffff
        return (v % 1_000_000).toString().padStart(6, '0')
    }

    @Test fun bothProvidersAgainstRealServer() {
        assumeTrue(port != null)
        MockWebServer().use { srv ->
            srv.dispatcher = mock
            srv.start(port!!)
            assertTrue(api.login(System.getenv("DRIVEHUB_TEST_USER") ?: "admin", pw) is LoginResult.Success)
            assertEquals(setOf("github", "google"), api.authStatus().oauthProviders.toSet())
            for (p in listOf("google", "github")) {
                assertEquals("OAUTH_NOT_LINKED", login(p).first.error)
                mock.deny = true
                assertEquals("OAUTH_CANCELLED", login(p).first.error)
                mock.deny = false

                val linkUrl = api.oauthLinkUrl(flows.begin(p, api.base.toString(), true))
                assertFalse(linkUrl.contains(api.tokens.accessToken!!))
                val cb = browse(linkUrl)
                assertEquals("linked", api.oauthExchange(cb.code!!, take(cb)).result)
                assertEquals("ext@example.com", api.identities().single { it.provider == p }.email)

                val (back, flow) = login(p)
                assertNotNull(api.oauthExchange(back.code!!, flow).session)
                assertEquals("OAUTH_CODE_INVALID", codeOf { api.oauthExchange(back.code!!, flow) })
                val (b2, f2) = login(p)
                assertEquals("OAUTH_CODE_INVALID", codeOf { api.oauthExchange(b2.code!!, f2.copy(verifier = Pkce.random())) })
            }
            val secret = post("api/auth/totp/setup", "{}")["secret"]!!.jsonPrimitive.content
            val recovery = post("api/auth/totp/enable", """{"code":"${totp(secret)}"}""")["recovery_codes"]!!.jsonArray
            for ((i, p) in listOf("google", "github").withIndex()) {
                fun ticket() = login(p).let { (cb, f) -> api.oauthExchange(cb.code!!, f) }.also { assertNull(it.session) }.totpTicket!!
                api.loginTotp(ticket(), code = totp(secret))
                api.loginTotp(ticket(), recoveryCode = recovery[i].jsonPrimitive.content)
                assertEquals("admin", api.me()["username"]!!.jsonPrimitive.content)
                api.unlinkIdentity(p)
                assertTrue(api.identities().none { it.provider == p })
                assertEquals("OAUTH_NOT_LINKED", login(p).first.error)
                assertEquals("OAUTH_IDENTITY_NOT_FOUND", codeOf { api.unlinkIdentity(p) })
            }
        }
    }
}
