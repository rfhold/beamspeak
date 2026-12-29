package io.beamspeak

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
import android.os.Build
import android.os.PowerManager
import io.beamspeak.core.ShareId

private const val CHANNEL = "voice"
private const val NOTE = 1
private const val MUTE = "mute"
private const val LEAVE = "leave"

/** Keeps voice going while another app is in front, and says so. */
class VoiceService : Service() {
    private var awake: PowerManager.WakeLock? = null
    /** The types for what the user shared before. */
    private var sharing = 0

    override fun onBind(intent: Intent?) = null

    override fun onCreate() {
        super.onCreate()
        running = this
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (app.screen == null) {
            stopSelf()
            return START_NOT_STICKY
        }
        val phone = app.phone
        val voice = app.screen?.voice
        when (intent?.action) {
            MUTE -> phone.setMuted(voice?.muted != true)
            LEAVE -> phone.leaveVoice()
        }
        hold(captured())
        if (awake == null) {
            val power = getSystemService(PowerManager::class.java)
            awake = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "beamspeak:voice").apply { acquire() }
        }
        if (voice?.on != true) stopSelf()
        return START_NOT_STICKY
    }

    /** What the user shares needs a type of its own. */
    private fun captured(): Int {
        val own = app.screen?.shares.orEmpty().filter { it.id is ShareId.Own }
        val screen = if (own.any { !it.isCamera }) FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION else 0
        return screen or if (own.any { it.isCamera }) FOREGROUND_SERVICE_TYPE_CAMERA else 0
    }

    private fun hold(captured: Int) {
        val listening = if (mayRecord()) FOREGROUND_SERVICE_TYPE_MICROPHONE else 0
        val types = FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK or listening or captured
        when {
            Build.VERSION.SDK_INT >= 30 -> startForeground(NOTE, note(this), types)
            // Of these, older versions only know the screen.
            Build.VERSION.SDK_INT == 29 -> startForeground(
                NOTE, note(this), types and (FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK or FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION),
            )
            else -> startForeground(NOTE, note(this))
        }
    }

    /** Gives back what it takes to capture, once that has ended. */
    private fun release() {
        val now = captured()
        val ended = sharing and now.inv() != 0
        sharing = now
        // Android may refuse it to apps that are not in front, and then it stays.
        if (ended) runCatching { hold(now) }
    }

    /** Without the app in view, nothing would show the user what they share. */
    override fun onTaskRemoved(rootIntent: Intent?) {
        for (share in app.screen?.shares.orEmpty()) (share.id as? ShareId.Own)?.let { app.phone.stopShare(it.place) }
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        awake?.release()
        running = null
        shown = null
        super.onDestroy()
    }

    companion object {
        private var running: VoiceService? = null

        /** What the notification says. */
        private var shown: String? = null

        fun show(app: App) {
            running?.release()
            val now = words(app)
            if (now == shown) return
            val first = shown == null
            if (!first) app.getSystemService(NotificationManager::class.java).notify(NOTE, note(app))
            // Android refuses this to apps that are not in front.
            else runCatching { app.startForegroundService(Intent(app, VoiceService::class.java)) }.onFailure { return }
            shown = now
        }

        /** Prepares for capturing something besides what is captured already. */
        fun capture(screen: Boolean = false, camera: Boolean = false): Boolean {
            val service = running ?: return false
            val more = (if (screen) FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION else 0) or
                if (camera) FOREGROUND_SERVICE_TYPE_CAMERA else 0
            return runCatching { service.hold(service.captured() or more) }.isSuccess
        }

        fun stop(app: App) {
            if (shown == null) return
            shown = null
            // One that is only starting finds out itself.
            running?.stopSelf()
        }

        private fun words(app: App): String {
            val own = app.screen?.shares.orEmpty().filter { it.id is ShareId.Own }
            return listOfNotNull(
                app.screen?.voice?.title,
                "muted".takeIf { app.screen?.voice?.muted == true },
                "sharing your screen".takeIf { own.any { !it.isCamera } },
                "sharing your camera".takeIf { own.any { it.isCamera } },
            ).joinToString()
        }

        private fun note(context: Context): Notification {
            val voice = context.app.screen?.voice
            val channel = NotificationChannel(CHANNEL, "Voice", NotificationManager.IMPORTANCE_LOW)
            context.getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
            val open = Intent(context, MainActivity::class.java)
            fun action(name: String, label: String): Notification.Action {
                val intent = Intent(context, VoiceService::class.java).setAction(name)
                val pending = PendingIntent.getService(context, 0, intent, PendingIntent.FLAG_IMMUTABLE)
                return Notification.Action.Builder(null, label, pending).build()
            }
            return Notification.Builder(context, CHANNEL)
                .setSmallIcon(R.drawable.ic_voice)
                .setContentTitle("In voice")
                .setContentText(words(context.app))
                .setContentIntent(PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE))
                .addAction(action(MUTE, if (voice?.muted == true) "Unmute" else "Mute"))
                .addAction(action(LEAVE, "Leave"))
                .setOngoing(true)
                .build()
        }
    }
}
