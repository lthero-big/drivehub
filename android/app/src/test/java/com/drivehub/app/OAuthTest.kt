package com.drivehub.app

import com.drivehub.app.core.*
import com.drivehub.app.data.ApiClient
import com.drivehub.app.data.MemoryTokenStore
import com.drivehub.app.data.OAuthExchangeResp
import com.drivehub.app.data.TokenPair
import okhttp3.HttpUrl.Companion.toHttpUrl
import org.junit.Assert.*
import org.junit.Test
import java.io.File

class OAuthTest {
    private class MemStorage : OAuthStorage { override var oauthFlow: String? = null; override var totpTicket: String? = null }

    private val store = MemStorage()
    private var clock = 1_000_000L
    private fun flows() = OAuthFlows(store) { clock }
    private val srv = "https://a.example/"

    // ---------------------------------------------------------------- deep link
    @Test fun parsesCodeAndError() {
        val ok = OAuthCallback.parse("drivehub://oauth/callback?code=c-1&state=s_1")!!
        assertEquals(listOf("c-1", "s_1", null), listOf(ok.code, ok.state, ok.error))
        val err = OAuthCallback.parse("drivehub://oauth/callback?error=OAUTH_NOT_LINKED&state=s")!!
        assertEquals(listOf(null, "OAUTH_NOT_LINKED"), listOf(err.code, err.error))
        assertFalse(ok.toString().contains("c-1"))
    }

    @Test fun rejectsForeignAndMalformedLinks() {
        listOf(
            null, "", "::", "https://oauth/callback?code=c&state=s", "thub://oauth/callback?code=c&state=s",
            "drivehub://evil/callback?code=c&state=s", "drivehub://oauth.evil/callback?code=c&state=s",
            "drivehub://u@oauth/callback?code=c&state=s", "drivehub://oauth:1/callback?code=c&state=s",
            "drivehub://oauth/other?code=c&state=s", "drivehub://oauth/callback/x?code=c&state=s",
            "drivehub://oauth/callback", "drivehub://oauth/callback?code=c", "drivehub://oauth/callback?state=s",
            "drivehub://oauth/callback?code=&state=s", "drivehub://oauth/callback?code=c&error=e&state=s",
            "drivehub://oauth/callback?code=c&code=d&state=s", "drivehub://oauth/callback?code=c&state=s#x",
            "drivehub://oauth/callback?code=%zz&state=s", "drivehub://oauth/callback?state=s&code=" + "c".repeat(3000),
        ).forEach { assertNull("$it", OAuthCallback.parse(it)) }
    }

    // ---------------------------------------------------------------- PKCE / start URL
    @Test fun pkceMatchesRfc7636() {
        assertEquals("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM", Pkce.challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"))
        val seen = List(50) { Pkce.random() }
        assertTrue(seen.all { it.matches(Regex("[A-Za-z0-9_-]{43}")) })
        assertEquals(50, seen.toSet().size)
    }

    @Test fun startUrlCarriesChallengeButNoSecrets() {
        val f = flows().begin("github", srv, link = false)
        val raw = ApiClient(srv, "1", 1, MemoryTokenStore("ACCESS", "REFRESH")).oauthStartUrl(f)
        val u = raw.toHttpUrl()
        assertEquals("/api/auth/oauth/github/start", u.encodedPath)
        assertEquals(setOf("platform", "code_challenge", "app_state"), u.queryParameterNames)
        assertEquals("android", u.queryParameter("platform"))
        assertEquals(f.state, u.queryParameter("app_state"))
        assertEquals(Pkce.challenge(f.verifier), u.queryParameter("code_challenge"))
        listOf(f.verifier, "ACCESS", "REFRESH").forEach { assertFalse(raw.contains(it)) }
    }

    // ---------------------------------------------------------------- pending flow
    @Test fun flowSurvivesRestartAndIsTakenOnce() {
        val f = flows().begin("google", srv, link = true)
        assertEquals(OAuthFlows.Taken.Ok(f), flows().take(f.state, srv)) // new instance = new process
        assertNull(store.oauthFlow)
        assertEquals(OAuthFlows.Taken.None, flows().take(f.state, srv))
    }

    @Test fun wrongStateKeepsThePendingFlow() {
        val f = flows().begin("google", srv, link = false)
        assertEquals(OAuthFlows.Taken.Invalid, flows().take("forged", srv))
        assertEquals(OAuthFlows.Taken.Ok(f), flows().take(f.state, srv))
    }

    @Test fun newFlowReplacesTheOld() {
        val a = flows().begin("google", srv, link = false)
        val b = flows().begin("google", srv, link = false)
        assertNotEquals(a.state, b.state); assertNotEquals(a.verifier, b.verifier)
        assertEquals(OAuthFlows.Taken.Invalid, flows().take(a.state, srv))
        assertEquals(OAuthFlows.Taken.Ok(b), flows().take(b.state, srv))
    }

    @Test fun otherServerAndExpiryDiscardTheFlow() {
        val a = flows().begin("google", srv, link = false)
        assertEquals(OAuthFlows.Taken.Invalid, flows().take(a.state, "https://b.example/"))
        assertNull(store.oauthFlow)
        val b = flows().begin("google", srv, link = false)
        clock += OAuthFlows.FLOW_TTL_MS + 1
        assertEquals(OAuthFlows.Taken.Invalid, flows().take(b.state, srv))
        assertNull(store.oauthFlow)
    }

    @Test fun damagedStorageIsIgnored() {
        store.oauthFlow = "{"; store.totpTicket = "[]"
        assertEquals(OAuthFlows.Taken.None, flows().take("s", srv)); assertNull(flows().totp(srv))
    }

    @Test fun totpTicketIsBoundToServerAndExpires() {
        flows().saveTotp(srv, "T")
        assertEquals("T", flows().totp(srv)); assertNull(flows().totp("https://b.example/"))
        clock += OAuthFlows.TOTP_TTL_MS + 1
        assertNull(flows().totp(srv))
    }

    @Test fun secretsDoNotPrint() {
        val f = flows().begin("google", srv, link = false)
        assertFalse(f.toString().contains(f.verifier)); assertFalse(f.toString().contains(f.state))
        assertFalse(TotpTicket(srv, "TICKET", 0).toString().contains("TICKET"))
        val r = OAuthExchangeResp("session", "google", TokenPair("ACCESS", "REFRESH"), "TICKET").toString()
        listOf("ACCESS", "REFRESH", "TICKET").forEach { assertFalse(r.contains(it)) }
    }

    // ---------------------------------------------------------------- texts
    @Test fun everyServerCodeTheAppCanSeeHasAText() {
        val rs = File("../../server/crates/api/src/oauth_api.rs").readText()
        val adminOnly = setOf("OAUTH_CONFIG_INCOMPLETE", "OAUTH_CONFIG_CHANGED")
        val codes = Regex("\"(OAUTH_[A-Z_]+)\"").findAll(rs).map { it.groupValues[1] }.toSet() - adminOnly
        assertTrue(codes.size > 10)
        assertEquals(codes, OAUTH_ERRORS.keys)
        assertEquals("第三方登录失败，请重试", oauthError("SOMETHING_NEW"))
    }
}
