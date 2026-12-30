package com.drivehub.app.ui

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.browser.customtabs.CustomTabsClient
import androidx.browser.customtabs.CustomTabsIntent
import androidx.browser.customtabs.CustomTabsService

/**
 * Opens [url] in a Custom Tab (the default browser if it supports them, else any that does),
 * falling back to a plain browser window. False when the device has no browser.
 */
fun openInBrowser(ctx: Context, url: String): Boolean {
    val uri = Uri.parse(url)
    if (uri.scheme != "https" && uri.scheme != "http") return false
    fun start(open: () -> Unit) = try { open(); true } catch (_: ActivityNotFoundException) { false } catch (_: SecurityException) { false }
    val tabs = ctx.packageManager.queryIntentServices(Intent(CustomTabsService.ACTION_CUSTOM_TABS_CONNECTION), 0)
        .map { it.serviceInfo.packageName }
    val pkg = CustomTabsClient.getPackageName(ctx, tabs)
    if (pkg != null && start {
            CustomTabsIntent.Builder().setShowTitle(true).build().apply { intent.setPackage(pkg) }.launchUrl(ctx, uri)
        }) return true
    return start { ctx.startActivity(Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE)) }
}
