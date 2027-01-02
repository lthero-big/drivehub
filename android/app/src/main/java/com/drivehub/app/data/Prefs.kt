package com.drivehub.app.data

import android.content.Context
import com.drivehub.app.BuildConfig
import com.drivehub.app.core.OAuthStorage
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.encodeToString
import java.io.File
import java.security.MessageDigest
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull

/** Server address + tokens (SharedPreferences, app-private). */
class Prefs(ctx: Context) : TokenStore, OAuthStorage {
    private val sp = ctx.applicationContext.getSharedPreferences("drivehub", Context.MODE_PRIVATE)
    var serverUrl: String?
        get() = sp.getString("server", null)
        set(v) { sp.edit().putString("server", v).apply() }
    override var accessToken: String?
        get() = sp.getString("access", null)
        set(v) { sp.edit().putString("access", v).apply() }
    override var refreshToken: String?
        get() = sp.getString("refresh", null)
        set(v) { sp.edit().putString("refresh", v).apply() }
    var username: String?
        get() = sp.getString("user", null)
        set(v) { sp.edit().putString("user", v).apply() }
    var switchStyle: String?
        get() = sp.getString("me_switch_style", null)
        set(v) { sp.edit().putString("me_switch_style", v).apply() }

    /** Appearance: [com.drivehub.app.ui.theme.ThemeMode.key]; null = follow system. */
    var theme: String?
        get() = sp.getString("theme", null)
        set(v) { sp.edit().putString("theme", v).apply() }
    /** Load real image/video thumbnails in file lists (fetches the file via /api/fs/download). */
    var thumbnails: Boolean
        get() = sp.getBoolean("thumbs", true)
        set(v) { sp.edit().putBoolean("thumbs", v).apply() }

    /** Mount opened most recently; a cold start lands there when it still exists (RHEA-280). */
    var lastMount: String?
        get() = sp.getString("last_mount", null)
        set(v) { sp.edit().putString("last_mount", v).apply() }
    /** Recently opened folders inside mounts, most recent first. */
    var recentDirs: List<String>
        get() = sp.getString("recent_dirs", null)?.split('\n')?.filter { it.isNotBlank() } ?: emptyList()
        set(v) { sp.edit().putString("recent_dirs", v.joinToString("\n")).apply() }
    /** Folder view mode: true = 3-column gallery, false = list. */
    var gridView: Boolean
        get() = sp.getBoolean("grid_view", false)
        set(v) { sp.edit().putBoolean("grid_view", v).apply() }

    fun uploadSession(key: String): String? = sp.getString("up:$key", null)
    fun setUploadSession(key: String, id: String?) { sp.edit().apply { if (id == null) remove("up:$key") else putString("up:$key", id) }.apply() }

    // commit(): a flow must be gone from disk before its code is redeemed.
    @android.annotation.SuppressLint("ApplySharedPref")
    private fun putNow(key: String, v: String?) { sp.edit().putString(key, v).commit() }
    override var oauthFlow: String?
        get() = sp.getString("oauth_flow", null)
        set(v) = putNow("oauth_flow", v)
    override var totpTicket: String?
        get() = sp.getString("totp_ticket", null)
        set(v) = putNow("totp_ticket", v)

    fun isCurrentServer(url: String): Boolean = serverUrl?.let(::canonical).let { it != null && it == canonical(url) }
    private fun canonical(url: String) = ApiClient.normalizeBase(url).toHttpUrlOrNull()

    /** The saved tokens as seen by a client of [server]: absent and read-only unless it is the current server. */
    fun tokensFor(server: String): TokenStore = object : TokenStore {
        override var accessToken: String?
            get() = this@Prefs.accessToken.takeIf { isCurrentServer(server) }
            set(v) { if (isCurrentServer(server)) this@Prefs.accessToken = v }
        override var refreshToken: String?
            get() = this@Prefs.refreshToken.takeIf { isCurrentServer(server) }
            set(v) { if (isCurrentServer(server)) this@Prefs.refreshToken = v }
    }

    fun client(): ApiClient? = serverUrl?.let(::clientFor)
    fun clientFor(url: String) = ApiClient(url, BuildConfig.VERSION_NAME, BuildConfig.API_VERSION, tokensFor(url))
}

fun sha1(s: String): String =
    MessageDigest.getInstance("SHA-1").digest(s.toByteArray()).joinToString("") { "%02x".format(it) }.take(16)

/**
 * Offline cache: directory listings (JSON, per server+path) so browsing works without network,
 * plus the downloaded-files folder (app-specific external storage, no permission needed).
 */
class OfflineCache(private val ctx: Context, private val server: String) {
    private val dir = File(ctx.filesDir, "listings").apply { mkdirs() }
    private fun f(path: String) = File(dir, sha1("$server|$path") + ".json")

    fun saveList(path: String, r: ListResp) { runCatching { f(path).writeText(AppJson.encodeToString(r)) } }
    fun loadList(path: String): ListResp? = runCatching { AppJson.decodeFromString<ListResp>(f(path).readText()) }.getOrNull()
    fun cachedAt(path: String): Long? = f(path).takeIf { it.exists() }?.lastModified()

    companion object {
        fun downloads(ctx: Context): File =
            (ctx.getExternalFilesDir("Download") ?: File(ctx.filesDir, "Download")).apply { mkdirs() }
        fun previews(ctx: Context): File = File(ctx.cacheDir, "preview").apply { mkdirs() }
    }
}
