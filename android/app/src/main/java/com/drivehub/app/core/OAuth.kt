package com.drivehub.app.core

import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import java.net.URI
import java.net.URLDecoder
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64

/** User-facing text for the server's stable `OAUTH_*` codes; same wording as web/src/lib/oauthErrors.ts. */
val OAUTH_ERRORS: Map<String, String> = mapOf(
    "OAUTH_NOT_LINKED" to "该账号尚未绑定，请先用密码登录，再到「我的 → 第三方登录」中绑定",
    "OAUTH_CANCELLED" to "已取消授权",
    "OAUTH_STATE_INVALID" to "授权流程已过期，请重试",
    "OAUTH_CODE_INVALID" to "登录凭证已过期或已使用，请重试",
    "OAUTH_TICKET_INVALID" to "绑定请求已过期，请重新点击绑定",
    "OAUTH_PROVIDER_DISABLED" to "该登录方式未启用",
    "OAUTH_UNKNOWN_PROVIDER" to "不支持该登录方式",
    "OAUTH_PROVIDER_ERROR" to "登录服务返回错误，请稍后重试",
    "OAUTH_REDIRECT_MISMATCH" to "回调地址与登录服务中登记的不一致，请联系管理员",
    "OAUTH_EXCHANGE_FAILED" to "无法向登录服务确认账号，请稍后重试；若持续失败，请联系管理员",
    "OAUTH_ACCOUNT_DISABLED" to "账号已停用，请联系管理员",
    "OAUTH_IDENTITY_IN_USE" to "该第三方账号已绑定其他用户",
    "OAUTH_PROVIDER_ALREADY_LINKED" to "你已绑定过该登录方式，如需更换请先解绑",
    "OAUTH_IDENTITY_NOT_FOUND" to "尚未绑定该登录方式",
    "OAUTH_LAST_LOGIN_METHOD" to "这是最后一种可用的登录方式，请先设置密码再解绑",
    "OAUTH_LOGIN_REQUIRED" to "登录已失效，请重新登录后再绑定",
    "OAUTH_SESSION_REQUIRED" to "需要使用账号登录后操作，不支持 API Token",
    "OAUTH_INVALID_REQUEST" to "请求参数无效",
    "OAUTH_INTERNAL" to "服务器内部错误，请稍后重试",
)

fun oauthError(code: String?): String = OAUTH_ERRORS[code] ?: "第三方登录失败，请重试"

fun oauthLabel(provider: String): String = when (provider) { "github" -> "GitHub"; "google" -> "Google"; else -> provider }

object Pkce {
    private val b64 = Base64.getUrlEncoder().withoutPadding()
    /** 256 random bits as 43 URL-safe characters: fits both `code_verifier` and `app_state`. */
    fun random(): String = b64.encodeToString(ByteArray(32).also { SecureRandom().nextBytes(it) })
    fun challenge(verifier: String): String =
        b64.encodeToString(MessageDigest.getInstance("SHA-256").digest(verifier.toByteArray(Charsets.US_ASCII)))
}

/** Parsed `drivehub://oauth/callback` link: exactly one of [code] and [error] is set. */
class OAuthCallback private constructor(val state: String, val code: String?, val error: String?) {
    override fun toString() = "OAuthCallback(redacted)"

    companion object {
        /** Null for anything but a well-formed callback; any app can send us an arbitrary link. */
        fun parse(raw: String?): OAuthCallback? {
            if (raw == null || raw.length > 2048) return null
            return try {
                val u = URI(raw)
                if (u.scheme != "drivehub" || u.rawAuthority != "oauth" || u.rawPath != "/callback" || u.rawFragment != null) return null
                val q = u.rawQuery.orEmpty().split('&').filter { '=' in it }
                    .map { URLDecoder.decode(it.substringBefore('='), "UTF-8") to URLDecoder.decode(it.substringAfter('='), "UTF-8") }
                if (q.map { it.first }.toSet().size != q.size) return null
                val m = q.toMap()
                fun get(k: String) = m[k]?.takeIf { it.isNotBlank() }
                val (state, code, error) = Triple(get("state") ?: return null, get("code"), get("error"))
                if ((code == null) == (error == null)) null else OAuthCallback(state, code, error)
            } catch (_: java.net.URISyntaxException) { null } catch (_: IllegalArgumentException) { null }
        }
    }
}

/** One authorization in progress. [server] is where it started and the only place its code may go. */
@Serializable
data class OAuthFlow(
    val provider: String, val server: String, val link: Boolean,
    val state: String, val verifier: String, val createdAt: Long,
) {
    override fun toString() = "OAuthFlow($provider, link=$link)"
}

/** 2FA ticket of a finished authorization, kept so a visit to the authenticator app cannot lose it. */
@Serializable
data class TotpTicket(val server: String, val ticket: String, val createdAt: Long) {
    override fun toString() = "TotpTicket(redacted)"
}

/** App-private storage; writes must be durable before returning. */
interface OAuthStorage {
    var oauthFlow: String?
    var totpTicket: String?
}

/** The single pending authorization. Survives process death; each one can be taken only once. */
class OAuthFlows(private val store: OAuthStorage, private val now: () -> Long = System::currentTimeMillis) {
    sealed interface Taken {
        data class Ok(val flow: OAuthFlow) : Taken
        /** Nothing pending: a repeated link, or the flow was already finished or cleared. */
        data object None : Taken
        /** Expired, not the pending flow, or started on another server. */
        data object Invalid : Taken
    }

    private inline fun <reified T> decode(s: String?): T? = s?.let { runCatching { Json.decodeFromString<T>(it) }.getOrNull() }
    private fun fresh(createdAt: Long, ttl: Long) = now() - createdAt in 0..ttl

    /** Starts a flow, replacing any earlier one. */
    @Synchronized
    fun begin(provider: String, server: String, link: Boolean): OAuthFlow =
        OAuthFlow(provider, server, link, Pkce.random(), Pkce.random(), now())
            .also { store.oauthFlow = Json.encodeToString(it) }

    /**
     * Hands out the flow that [state] belongs to and forgets it, before its code is redeemed.
     * A foreign state leaves the pending flow alone, so another app cannot cancel it.
     */
    @Synchronized
    fun take(state: String, server: String?): Taken {
        val f = decode<OAuthFlow>(store.oauthFlow) ?: return Taken.None
        if (!fresh(f.createdAt, FLOW_TTL_MS)) { store.oauthFlow = null; return Taken.Invalid }
        if (!MessageDigest.isEqual(f.state.toByteArray(), state.toByteArray())) return Taken.Invalid
        store.oauthFlow = null
        return if (f.server == server) Taken.Ok(f) else Taken.Invalid
    }

    fun saveTotp(server: String, ticket: String) { store.totpTicket = Json.encodeToString(TotpTicket(server, ticket, now())) }
    fun totp(server: String): String? =
        decode<TotpTicket>(store.totpTicket)?.takeIf { it.server == server && fresh(it.createdAt, TOTP_TTL_MS) }?.ticket

    @Synchronized
    fun clear() { store.oauthFlow = null; store.totpTicket = null }

    companion object {
        /** Same lifetimes as the server's. */
        const val FLOW_TTL_MS = 10 * 60_000L
        const val TOTP_TTL_MS = 5 * 60_000L
    }
}
