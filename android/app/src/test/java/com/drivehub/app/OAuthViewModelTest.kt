package com.drivehub.app

import android.app.Application
import android.content.Intent
import android.net.Uri
import android.os.Looper
import androidx.lifecycle.ViewModelStore
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.drivehub.app.core.OAuthCallback
import com.drivehub.app.core.Pkce
import com.drivehub.app.core.oauthError
import com.drivehub.app.data.Prefs
import com.drivehub.app.ui.AppViewModel
import com.drivehub.app.ui.Stage
import com.drivehub.app.ui.openInBrowser
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.util.concurrent.CopyOnWriteArrayList

/** The whole app side of Google / GitHub login against a fake server. */
@RunWith(AndroidJUnit4::class)
@Config(sdk = [34])
class OAuthViewModelTest {
    private class Fake : Dispatcher() {
        val srv = MockWebServer().also { it.dispatcher = this; it.start() }
        val seen = CopyOnWriteArrayList<RecordedRequest>()
        val bodies = CopyOnWriteArrayList<String>()
        var exchange = MockResponse().setBody("""{"result":"session","provider":"github","session":{"access_token":"A1","refresh_token":"R1"}}""")
        var totp = MockResponse().setBody("""{"access_token":"A2","refresh_token":"R2"}""")
        var identities = "[]"
        var minApp = "0.1.0"
        var unlink = MockResponse().setBody("""{"ok":true}""")
        val url get() = srv.url("/").toString()

        override fun dispatch(r: RecordedRequest): MockResponse {
            seen += r
            val authed = r.getHeader("Authorization") != null
            return when (r.requestUrl!!.encodedPath) {
                "/api/version" -> MockResponse().setBody("""{"server_version":"0.2.0","api_version":1,"min_app_version":"$minApp"}""")
                "/api/auth/status" -> MockResponse().setBody("""{"initialized":true,"oauth_providers":["github","google"]}""")
                "/api/auth/me" -> if (authed) MockResponse().setBody("""{"username":"bob"}""") else MockResponse().setResponseCode(401)
                "/api/auth/oauth/exchange" -> { bodies += r.body.readUtf8(); exchange }
                "/api/auth/login/totp" -> totp
                "/api/auth/identities" -> MockResponse().setBody(identities)
                "/api/auth/oauth/github/link-ticket" -> MockResponse().setBody("""{"ticket":"T","expires_in":60,"start_url":"https://public.example/api/auth/oauth/github/start?link_ticket=T"}""")
                "/api/auth/identities/github" -> unlink
                "/api/fs/list" -> MockResponse().setBody("""{"path":"/","items":[]}""")
                else -> MockResponse().setResponseCode(404).setBody("{}")
            }
        }
        fun count(path: String) = seen.count { it.requestUrl!!.encodedPath == path }
    }

    private val app = ApplicationProvider.getApplicationContext<Application>()
    private val prefs = Prefs(app)
    private val fakes = mutableListOf<Fake>()
    private val vms = mutableListOf<ViewModelStore>()
    private fun fake() = Fake().also { fakes += it }
    private lateinit var s: Fake

    @Before fun setUp() { s = fake(); prefs.serverUrl = s.url.trimEnd('/') }
    @After fun tearDown() {
        vms.forEach { it.clear() }
        while (OAuthInbox.channel.tryReceive().isSuccess) Unit
        fakes.forEach { it.srv.shutdown() }
    }

    private fun until(what: String, ok: () -> Boolean) {
        val end = System.nanoTime() + 10_000_000_000
        while (true) {
            shadowOf(Looper.getMainLooper()).idle()
            if (ok()) return
            assertTrue("timed out: $what", System.nanoTime() < end)
            Thread.sleep(10)
        }
    }
    private fun settle() = repeat(20) { shadowOf(Looper.getMainLooper()).idle(); Thread.sleep(10) }

    /** A new process: fresh view model, same storage. */
    private fun launchApp(): AppViewModel =
        AppViewModel(app).also { vm -> vms += ViewModelStore().also { it.put("vm", vm) } }
    private fun kill() = vms.forEach { it.clear() }

    private fun login(vm: AppViewModel) = (vm.stage.value as Stage.Login)
    private fun atLogin(): AppViewModel = launchApp().also { vm -> until("login") { vm.stage.value is Stage.Login } }
    private fun atMain(): AppViewModel {
        prefs.accessToken = "old.access"; prefs.refreshToken = "old.refresh"
        return launchApp().also { vm -> until("main") { vm.stage.value == Stage.Main } }
    }
    private fun page(vm: AppViewModel): String {
        until("browser") { vm.browserUrl.value != null }
        return vm.browserUrl.value!!.also { vm.browserUrl.value = null }
    }
    private fun state(url: String) = url.toHttpUrl().queryParameter("app_state")!!
    private fun back(query: String) {
        assertTrue(OAuthInbox.channel.trySend(OAuthCallback.parse("drivehub://oauth/callback?$query")!!).isSuccess)
    }

    @Test fun loginStoresSessionAndUserName() {
        prefs.username = "previous"
        val vm = atLogin()
        vm.oauthLogin("github")
        assertFalse(login(vm).busy) // returning without a result must leave the form usable
        val url = page(vm)
        back("code=C1&state=${state(url)}")
        until("main") { vm.stage.value == Stage.Main }
        assertEquals(listOf("A1", "R1", "bob"), listOf(prefs.accessToken, prefs.refreshToken, prefs.username))
        assertNull(prefs.oauthFlow)
        val b = Json.parseToJsonElement(s.bodies.single()).jsonObject
        assertEquals("C1", b["code"]!!.jsonPrimitive.content)
        assertEquals(url.toHttpUrl().queryParameter("code_challenge"), Pkce.challenge(b["code_verifier"]!!.jsonPrimitive.content))
    }

    @Test fun coldStartFinishesTheFlowOfAKilledProcess() {
        val url = atLogin().let { it.oauthLogin("github"); page(it) }
        kill()
        back("code=C1&state=${state(url)}") // delivered before the new process has connected
        val vm = launchApp()
        until("main") { vm.stage.value == Stage.Main }
        assertEquals("A1", prefs.accessToken)
    }

    @Test fun repeatedCallbackIsRedeemedOnce() {
        val vm = atLogin()
        vm.oauthLogin("github")
        val q = "code=C1&state=${state(page(vm))}"
        back(q); back(q)
        until("main") { vm.stage.value == Stage.Main }
        back(q); settle()
        assertEquals(1, s.count("/api/auth/oauth/exchange"))
        assertEquals(Stage.Main, vm.stage.value)
        assertNull(vm.message.value)
    }

    @Test fun forgedStateIsNotRedeemed() {
        val vm = atLogin()
        vm.oauthLogin("github")
        val good = state(page(vm))
        back("code=EVIL&state=forged")
        until("error") { login(vm).error != null }
        assertEquals(oauthError("OAUTH_STATE_INVALID"), login(vm).error)
        assertEquals(0, s.count("/api/auth/oauth/exchange"))
        back("code=C1&state=$good")
        until("main") { vm.stage.value == Stage.Main }
    }

    @Test fun cancelAndErrorsAllowAnImmediateRetry() {
        val vm = atLogin()
        for ((code, text) in listOf("OAUTH_CANCELLED" to "已取消授权", "OAUTH_NOT_LINKED" to oauthError("OAUTH_NOT_LINKED"))) {
            vm.oauthLogin("github")
            back("error=$code&state=${state(page(vm))}")
            until(code) { login(vm).error == text }
            assertFalse(login(vm).busy)
        }
        s.exchange = MockResponse().setResponseCode(400).setBody("""{"error":"x","code":"OAUTH_CODE_INVALID"}""")
        vm.oauthLogin("google")
        back("code=C&state=${state(page(vm))}")
        until("code invalid") { login(vm).error == oauthError("OAUTH_CODE_INVALID") }
        assertFalse(login(vm).busy)
        assertNull(prefs.accessToken)
    }

    @Test fun networkFailureIsReported() {
        val vm = atLogin()
        vm.oauthLogin("github")
        val st = state(page(vm))
        s.srv.shutdown()
        back("code=C&state=$st")
        until("network") { login(vm).error == "网络连接失败，请检查网络后重试" }
        assertFalse(login(vm).busy)
    }

    @Test fun totpTicketSurvivesProcessDeath() {
        s.exchange = MockResponse().setBody("""{"result":"totp_required","provider":"github","totp_ticket":"TT"}""")
        val a = atLogin()
        a.oauthLogin("github")
        back("code=C&state=${state(page(a))}")
        until("totp") { login(a).ticket == "TT" }
        kill()
        val b = atLogin()
        assertTrue(login(b).totpPending); assertEquals("TT", login(b).ticket)
        b.totpTicket(recoveryCode = "AAAA-BBBB")
        until("main") { b.stage.value == Stage.Main }
        assertEquals(listOf("A2", "bob", null), listOf(prefs.accessToken, prefs.username, prefs.totpTicket))
    }

    @Test fun expiredTotpTicketReturnsToTheLoginForm() {
        s.exchange = MockResponse().setBody("""{"result":"totp_required","totp_ticket":"TT"}""")
        s.totp = MockResponse().setResponseCode(401).setBody("""{"error":"invalid code"}""")
        val vm = atLogin()
        vm.oauthLogin("github")
        back("code=C&state=${state(page(vm))}")
        until("totp") { login(vm).ticket == "TT" }
        vm.totpTicket(code = "000000")
        until("wrong code") { login(vm).error != null }
        assertEquals("TT", login(vm).ticket)
        s.totp = MockResponse().setResponseCode(401).setBody("""{"error":"ticket expired"}""")
        vm.totpTicket(code = "000000")
        until("expired") { !login(vm).totpPending }
        assertNull(prefs.totpTicket)
    }

    @Test fun linkUsesATicketAndTheSession() {
        val vm = atMain()
        vm.oauthLink("github")
        val url = page(vm)
        assertTrue(url.startsWith("https://public.example/api/auth/oauth/github/start?link_ticket=T&"))
        listOf("old.access", "old.refresh").forEach { assertFalse(url.contains(it)) }
        s.exchange = MockResponse().setBody("""{"result":"linked","provider":"github"}""")
        s.identities = """[{"provider":"github","subject":"1","email":"bob@example.com","created_at":1}]"""
        back("code=C&state=${state(url)}")
        until("linked") { vm.linked.value.ids?.singleOrNull()?.email == "bob@example.com" }
        assertEquals("GitHub 已绑定，下次可直接用它登录", vm.message.value)
        assertEquals("Bearer old.access", s.seen.single { it.requestUrl!!.encodedPath == "/api/auth/oauth/exchange" }.getHeader("Authorization"))
        assertEquals("old.access", prefs.accessToken)
    }

    @Test fun linkConflictAndLastMethodShowTheServersReason() {
        val vm = atMain()
        s.exchange = MockResponse().setResponseCode(409).setBody("""{"error":"x","code":"OAUTH_IDENTITY_IN_USE"}""")
        vm.oauthLink("github")
        back("code=C&state=${state(page(vm))}")
        until("in use") { vm.message.value == "该第三方账号已绑定其他用户" }
        s.unlink = MockResponse().setResponseCode(409).setBody("""{"error":"x","code":"OAUTH_LAST_LOGIN_METHOD"}""")
        vm.oauthUnlink("github")
        until("last") { vm.message.value == "这是最后一种可用的登录方式，请先设置密码再解绑" }
        assertNull(vm.linked.value.busy)
    }

    @Test fun changingServerDropsFlowAndNeverSendsOldTokens() {
        val vm = atMain()
        vm.oauthLink("github")
        val st = state(page(vm))
        val other = fake()
        vm.changeServer()
        vm.connect(other.url)
        until("login") { vm.stage.value is Stage.Login }
        back("code=C&state=$st"); settle()
        assertNull(prefs.accessToken); assertNull(prefs.refreshToken)
        assertTrue(other.seen.isNotEmpty())
        other.seen.forEach { assertNull(it.path, it.getHeader("Authorization")) }
        listOf("/api/auth/refresh", "/api/auth/oauth/exchange").forEach { assertEquals(it, 0, other.count(it) + s.count(it)) }
    }

    @Test fun incompatibleNewServerSeesNoTokens() {
        val vm = atMain()
        val other = fake().also { it.minApp = "99.0.0" }
        vm.changeServer(); vm.connect(other.url)
        until("update check") { vm.stage.value is Stage.Blocked && other.count("/api/client/android/latest") == 1 }
        other.seen.forEach { assertNull(it.path, it.getHeader("Authorization")) }
        assertEquals("old.access", prefs.accessToken)
    }

    @Test fun failedServerChangeKeepsTheLogin() {
        val vm = atMain()
        val dead = fake().also { it.srv.shutdown() }
        vm.changeServer(); vm.connect(dead.url)
        until("error") { (vm.stage.value as? Stage.Setup)?.error != null }
        assertEquals("old.access", prefs.accessToken)
        vm.connect(s.url)
        until("main") { vm.stage.value == Stage.Main }
    }

    @Test fun clientOfAFormerServerLosesTheTokens() {
        prefs.accessToken = "A"; prefs.refreshToken = "R"
        val old = prefs.client()!!
        assertEquals("Bearer A", old.authHeader())
        prefs.serverUrl = "https://other.example"
        assertNull(old.authHeader())
        old.tokens.accessToken = "stale"
        assertEquals("A", prefs.accessToken)
    }

    @Test fun logoutClearsAPendingFlow() {
        val vm = atMain()
        vm.oauthLink("github"); page(vm)
        assertNotNull(prefs.oauthFlow)
        vm.logout()
        until("login") { vm.stage.value is Stage.Login }
        assertNull(prefs.oauthFlow)
    }

    // ---------------------------------------------------------------- activity
    @Test fun callbackActivityForwardsWithoutTheLink() {
        val link = Intent(Intent.ACTION_VIEW, Uri.parse("drivehub://oauth/callback?code=SECRET&state=st")).addCategory(Intent.CATEGORY_BROWSABLE)
        val info = app.packageManager.resolveActivity(link, 0)!!.activityInfo
        assertEquals(OAuthCallbackActivity::class.java.name, info.name)
        val a = Robolectric.buildActivity(OAuthCallbackActivity::class.java, link).create().get()
        assertTrue(a.isFinishing)
        assertEquals("SECRET", OAuthInbox.channel.tryReceive().getOrNull()?.code)
        val next = shadowOf(a).nextStartedActivity
        assertEquals(MainActivity::class.java.name, next.component!!.className)
        assertNull(next.data); assertNull(next.extras)
        for (bad in listOf("drivehub://evil/callback?code=c&state=s", "other://oauth/callback?code=c&state=s"))
            assertNull(app.packageManager.resolveActivity(Intent(Intent.ACTION_VIEW, Uri.parse(bad)), 0))
    }

    @Test fun missingBrowserIsReported() {
        shadowOf(app).checkActivities(true)
        val a = Robolectric.buildActivity(android.app.Activity::class.java).get()
        assertFalse(openInBrowser(a, "https://a.example/"))
        assertFalse(openInBrowser(a, "file:///etc/hosts"))
        val vm = atLogin()
        vm.oauthLogin("github"); page(vm); vm.noBrowser()
        assertTrue(login(vm).error!!.contains("浏览器")); assertNull(prefs.oauthFlow)
    }
}
