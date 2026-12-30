package com.drivehub.app

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import com.drivehub.app.core.OAuthCallback
import kotlinx.coroutines.channels.Channel

/** Callbacks waiting for the view model. In memory only: codes are never written to disk. */
object OAuthInbox {
    val channel = Channel<OAuthCallback>(8)
}

/**
 * Receives `drivehub://oauth/callback`, passes it on in memory and closes. It is excluded from
 * recents and the main activity is started without the link, so the code is not kept in any task
 * and reopening the app from recents cannot replay it.
 */
class OAuthCallbackActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (savedInstanceState == null) OAuthCallback.parse(intent?.dataString)?.let { OAuthInbox.channel.trySend(it) }
        // CLEAR_TOP also closes the Custom Tab that sits above the main activity.
        startActivity(
            Intent(this, MainActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP),
        )
        finish()
    }
}
