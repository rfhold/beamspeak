package io.beamspeak

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
import android.os.Build
import android.os.PowerManager

private const val CHANNEL = "voice"
private const val NOTE = 1
private const val MUTE = "mute"
private const val LEAVE = "leave"

/** Keeps voice going while another app is in front, and says so. */
class VoiceService : Service() {
    private var awake: PowerManager.WakeLock? = null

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
        val listening = if (mayRecord()) FOREGROUND_SERVICE_TYPE_MICROPHONE else 0
        val note = note(this)
        if (Build.VERSION.SDK_INT >= 30) startForeground(NOTE, note, FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK or listening)
        else startForeground(NOTE, note)
        if (awake == null) {
            val power = getSystemService(PowerManager::class.java)
            awake = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "beamspeak:voice").apply { acquire() }
        }
        if (voice?.on != true) stopSelf()
        return START_NOT_STICKY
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
        private var shown: Pair<String, Boolean>? = null

        fun show(app: App) {
            val voice = app.screen?.voice ?: return
            val now = voice.title to voice.muted
            if (now == shown) return
            val first = shown == null
            if (!first) app.getSystemService(NotificationManager::class.java).notify(NOTE, note(app))
            // Android refuses this to apps that are not in front.
            else runCatching { app.startForegroundService(Intent(app, VoiceService::class.java)) }.onFailure { return }
            shown = now
        }

        fun stop(app: App) {
            if (shown == null) return
            shown = null
            // One that is only starting finds out itself.
            running?.stopSelf()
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
                .setContentText(voice?.title.orEmpty() + if (voice?.muted == true) ", muted" else "")
                .setContentIntent(PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE))
                .addAction(action(MUTE, if (voice?.muted == true) "Unmute" else "Mute"))
                .addAction(action(LEAVE, "Leave"))
                .setOngoing(true)
                .build()
        }
    }
}
