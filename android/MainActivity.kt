// Dust's Android activity, in place of the one dx writes (Dioxus.toml,
// `application.android_main_activity`). dx reads this file as it is, with
// no template filled in, so the application id is written out.
//
// From Android 15 an app targeting SDK 35 or later is drawn edge to edge:
// the window reaches under the status bar, the navigation bar and a display
// cutout, and the keyboard no longer shrinks it. wry puts the webview in the
// activity's content as it is, so the page would sit under the bars and the
// keyboard would cover the answer box. Here the content keeps clear of them
// all, padded by their insets, which it then consumes, so the page is laid
// out between the bars and above the keyboard and no inset reaches it twice.
// The bars show the window's background behind them, the paper of the
// app's theme (assets/android/values*/styles.xml).
//
// No deprecated window call is made for it (Window.setStatusBarColor and
// Window.setNavigationBarColor are deprecated in Android 15): the bars'
// colours and icons come from the theme.
//
// Sync's sign-in is asked for here too (src/sync/auth/android.rs): Google
// Play services' authorization, for Drive's app data folder alone. The app
// asks over JNI and looks for the answer; nothing here calls into Rust.
// Play services needs the dependency the Gradle hook adds
// (scripts/android-gradle-hook.sh), and knows the app by its package and
// signing key, tied to the project in Google's console (docs/sync.md).

package dev.dioxus.main

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import android.view.View
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.Keep
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import com.google.android.gms.auth.api.identity.AuthorizationRequest
import com.google.android.gms.auth.api.identity.AuthorizationResult
import com.google.android.gms.auth.api.identity.Identity
import com.google.android.gms.common.api.Scope
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

typealias BuildConfig = dev.dust.morse.BuildConfig

/// Drive's app data folder: the one scope sync asks for.
private const val DRIVE_APPDATA = "https://www.googleapis.com/auth/drive.appdata"

/// The longest the app waits for an answer (`ASKING_MS`, in
/// src/sync/auth/android.rs): one it has not taken by then, it gave up
/// waiting for.
private const val DRIVE_WAIT_MS = 10 * 60_000L

class MainActivity : WryActivity() {
    // The process's, not the activity's: Android makes the activity anew
    // under Play services' sheet when it likes, and the answer then comes
    // back to the new one, which must know the request it answers, count
    // on from the last number, and hold what the app has yet to take.
    companion object {
        /// Each request's answer, by its number, with when it came, until
        /// the app takes it. One the app gave up waiting for is let go as a
        /// later answer comes, once it is older than the app waits for any.
        private val driveAnswers = ConcurrentHashMap<Long, Pair<String, Long>>()
        private val driveRequests = AtomicLong()
        /// The request waiting on the user's answer in Play services'
        /// sheet, 0 for none: one at a time, as its answer comes back to it
        /// alone.
        @Volatile private var driveAsking = 0L
    }

    private lateinit var driveConsent: ActivityResultLauncher<IntentSenderRequest>

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Registered before the activity starts, as a result launcher must
        // be: the user's answer comes back to it.
        driveConsent = registerForActivityResult(
            ActivityResultContracts.StartIntentSenderForResult()
        ) { result ->
            val id = driveAsking
            driveAsking = 0L
            val data = result.data
            if (result.resultCode != Activity.RESULT_OK || data == null) {
                keepAnswer(id, "cancelled")
                return@registerForActivityResult
            }
            try {
                val authorized = Identity.getAuthorizationClient(this)
                    .getAuthorizationResultFromIntent(data)
                answerDrive(id, authorized)
            } catch (e: Exception) {
                keepAnswer(id, "error " + (e.message ?: e.javaClass.simpleName))
            }
        }
        // Before Android 15 the window is not edge to edge: the system keeps
        // the content clear of the bars itself, as it always has.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
            keepClearOfSystemBars()
        }
    }

    /// Keep the app running while the stream of groups, or QSOs between
    /// other stations, play on the Listen screen (`on`), or let
    /// the system stop it out of sight again as it stops any app: the
    /// service started, or told to stop itself (ListenService). Called on
    /// this thread, over JNI (src/keep_playing.rs).
    ///
    /// Told to stop by a start with a word for it, not by stopService: a
    /// service asked to start in the foreground and stopped before it could
    /// say so is taken by Android for one that never did, which ends the
    /// app. Where the service cannot be started, as with the app out of
    /// sight and no service running, there is none to stop, and the stream
    /// plays for as long as the system lets it.
    @Keep
    fun dustKeepPlaying(on: Boolean) {
        val service = Intent(this, ListenService::class.java)
        try {
            if (on) {
                ContextCompat.startForegroundService(this, service)
            } else {
                startService(service.setAction(ListenService.STOP))
            }
        } catch (e: Exception) {
            // Refused: nothing to do about it here.
        }
    }

    /// Ask Play services for a token to Drive's app data folder, `asking`
    /// the user in its own sheet where it needs to: the request's number,
    /// for the app to look for the answer by (dustDriveAnswer). Called from
    /// the app's own thread, over JNI.
    @Keep
    fun dustDriveAuthorize(asking: Boolean): Long {
        val id = driveRequests.incrementAndGet()
        runOnUiThread {
            val request = AuthorizationRequest.builder()
                .setRequestedScopes(listOf(Scope(DRIVE_APPDATA)))
                .build()
            Identity.getAuthorizationClient(this)
                .authorize(request)
                .addOnSuccessListener { result ->
                    val consent = result.pendingIntent
                    if (!result.hasResolution() || consent == null) {
                        answerDrive(id, result)
                    } else if (!asking) {
                        keepAnswer(id, "needs-user")
                    } else if (driveAsking != 0L) {
                        keepAnswer(id, "busy")
                    } else {
                        driveAsking = id
                        try {
                            driveConsent.launch(IntentSenderRequest.Builder(consent.intentSender).build())
                        } catch (e: Exception) {
                            driveAsking = 0L
                            keepAnswer(id, "error " + (e.message ?: e.javaClass.simpleName))
                        }
                    }
                }
                .addOnFailureListener { e ->
                    keepAnswer(id, "error " + (e.message ?: e.javaClass.simpleName))
                }
        }
        return id
    }

    /// The answer to the request `id`, once there is one, taken: `token
    /// <token>`, `needs-user`, `cancelled`, `busy` (the user is asked
    /// already, for another request), or `error <why>`.
    @Keep
    fun dustDriveAnswer(id: Long): String? = driveAnswers.remove(id)?.first

    private fun answerDrive(id: Long, result: AuthorizationResult) {
        val token = result.accessToken
        val granted = result.grantedScopes.any { it == DRIVE_APPDATA }
        keepAnswer(id, when {
            token == null -> "error no token"
            !granted -> "error Dust was not given its folder in your Google Drive"
            else -> "token $token"
        })
    }

    /// Keep `answer` for the app to take as the answer to the request `id`,
    /// letting go of every answer kept longer than the app waits for one.
    private fun keepAnswer(id: Long, answer: String) {
        val now = SystemClock.elapsedRealtime()
        driveAnswers.values.removeAll { now - it.second > DRIVE_WAIT_MS }
        driveAnswers[id] = answer to now
    }

    /// The content padded by the bars, a display cutout and the keyboard,
    /// whichever reaches furthest at the foot, on every change of them.
    private fun keepClearOfSystemBars() {
        val content = findViewById<View>(android.R.id.content)
        ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
            )
            val keyboard = insets.getInsets(WindowInsetsCompat.Type.ime())
            view.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, keyboard.bottom))
            WindowInsetsCompat.CONSUMED
        }
    }
}

/// What tells Android that Dust is playing, while the stream of groups, or
/// QSOs between other stations, play: a foreground service of the media kind, with the notice one must
/// show. While it runs the system keeps the app's process with the screen
/// dark or another app in front, where it stops any other, and its wake
/// lock keeps the processor on for the stream's timers. The sound itself
/// is the app's, as ever: the service plays nothing.
class ListenService : Service() {
    companion object {
        /// The word a start carries to stop the service (dustKeepPlaying).
        const val STOP = "dev.dust.morse.STOP_LISTENING"
        private const val CHANNEL = "listen"
        private const val NOTICE = 1
        /// The longest the processor is kept on for one stream: past any
        /// drive, and an end to it should the app never say stop.
        private const val AWAKE_MS = 6 * 60 * 60_000L
    }

    private var awake: PowerManager.WakeLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Said first, whatever the start asks: a start in the foreground
        // must be answered so, even one about to stop.
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(NOTICE, notice(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
            } else {
                startForeground(NOTICE, notice())
            }
        } catch (e: Exception) {
            stopSelf()
            return START_NOT_STICKY
        }
        if (intent?.action == STOP) {
            stopSelf()
            return START_NOT_STICKY
        }
        if (awake == null) {
            val power = getSystemService(Context.POWER_SERVICE) as PowerManager
            awake = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "dust:listen").apply {
                setReferenceCounted(false)
                acquire(AWAKE_MS)
            }
        }
        // Not started again by the system once its process is gone: the
        // stream went with it.
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        awake?.let { if (it.isHeld) it.release() }
        awake = null
        super.onDestroy()
    }

    /// The app swiped away from the recents: nothing is left to play.
    override fun onTaskRemoved(rootIntent: Intent?) {
        stopSelf()
        super.onTaskRemoved(rootIntent)
    }

    /// The notice a foreground service shows: that Dust is playing, quiet,
    /// and a tap on it brings the app back.
    private fun notice(): Notification {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(CHANNEL, "Listening", NotificationManager.IMPORTANCE_LOW)
            channel.setShowBadge(false)
            (getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager)
                .createNotificationChannel(channel)
        }
        val back = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        return NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentTitle("Dust")
            .setContentText("Playing from the Listen screen")
            .setCategory(NotificationCompat.CATEGORY_TRANSPORT)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setOngoing(true)
            .setContentIntent(back)
            .build()
    }
}
