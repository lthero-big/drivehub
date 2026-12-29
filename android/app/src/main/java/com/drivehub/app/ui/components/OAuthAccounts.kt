package com.drivehub.app.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Key
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.drivehub.app.R
import com.drivehub.app.core.oauthLabel
import com.drivehub.app.ui.LinkedState
import com.drivehub.app.ui.theme.Dh
import com.drivehub.app.ui.theme.Radius

@Composable
private fun providerIcon(p: String): ImageVector = when (p) {
    "github" -> ImageVector.vectorResource(R.drawable.ic_github)
    "google" -> ImageVector.vectorResource(R.drawable.ic_google)
    else -> Icons.Default.Key
}

/** Provider mark for the login buttons; Google keeps its brand colours. */
@Composable
fun OAuthIcon(p: String) = Icon(providerIcon(p), null, Modifier.size(18.dp), if (p == "google") Color.Unspecified else Dh.c.fg)

/** 「第三方登录」: enabled providers plus any still linked, with link / unlink actions. */
@Composable
fun OAuthAccounts(s: LinkedState, onLink: (String) -> Unit, onUnlink: (String) -> Unit, onRetry: () -> Unit) {
    val c = Dh.c
    var confirm by remember { mutableStateOf<String?>(null) }
    SectionLabel("第三方登录")
    GroupCard {
        val ids = s.ids
        if (ids == null) {
            if (s.error != null) GroupRow(null, "加载失败，点按重试", s.error, first = true, trailing = null, onClick = onRetry)
            else GroupRow(null, "正在加载…", tint = c.fg2, first = true, trailing = null)
            return@GroupCard
        }
        val shown = (s.enabled + ids.map { it.provider }).distinct().sorted()
        if (shown.isEmpty()) GroupRow(null, "管理员尚未启用第三方登录", tint = c.fg2, first = true, trailing = null)
        shown.forEachIndexed { i, p ->
            val mine = ids.filter { it.provider == p }
            val who = if (mine.isEmpty()) "未绑定" else "已绑定 · " + mine.joinToString("、") { it.email ?: "ID ${it.subject}" }
            GroupRow(
                providerIcon(p), oauthLabel(p), if (p in s.enabled) who else "$who（管理员已停用）", first = i == 0,
                trailing = {
                    val action = if (mine.isEmpty()) "绑定" else "解绑"
                    if (s.busy == p) Box(Modifier.size(48.dp), androidx.compose.ui.Alignment.Center) {
                        CircularProgressIndicator(Modifier.size(20.dp).semantics { contentDescription = "正在处理" }, color = c.fg2, strokeWidth = 2.dp)
                    } else TextButton(
                        { if (mine.isEmpty()) onLink(p) else confirm = p },
                        Modifier.semantics { contentDescription = "$action ${oauthLabel(p)}" },
                        enabled = s.busy == null,
                        colors = ButtonDefaults.textButtonColors(contentColor = if (mine.isEmpty()) c.accent else c.fg2, disabledContentColor = c.fg3),
                    ) { Text(action) }
                },
            )
        }
    }
    confirm?.let { p ->
        AlertDialog(
            { confirm = null },
            title = { Text("解绑 ${oauthLabel(p)}？", color = c.fg) },
            text = { Text("解绑后将不能再用它登录此账号。", color = c.fg2) },
            confirmButton = { TextButton({ confirm = null; onUnlink(p) }) { Text("解绑", color = c.danger) } },
            dismissButton = { TextButton({ confirm = null }) { Text("取消", color = c.fg2) } },
            containerColor = c.surface,
            shape = Radius.xl,
        )
    }
}
