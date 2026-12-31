package io.beamspeak

import android.app.Notification
import android.app.Activity
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.Ringtone
import android.media.RingtoneManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import io.beamspeak.core.Notice
import io.beamspeak.core.Ringing
import io.beamspeak.core.Screen
import java.util.UUID

private const val MESSAGES = "messages"
private const val CALLS = "calls"
private const val MESSAGE = 2
private const val CALL = 3
private const val SERVER = "server"
private const val SCOPE = "scope"
private const val TOKEN = "token"
/** Notifications from before a restart have another token, which has to be replaced. */
private const val FLAGS = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT

/** What the user chose on a notification. */
const val OPEN = "io.beamspeak.OPEN"
const val ANSWER = "io.beamspeak.ANSWER"
private const val DECLINE = "io.beamspeak.DECLINE"

/** Tells of messages and calls while the user looks elsewhere, and rings. */
class Notices(private val app: App) {
    private val manager = app.getSystemService(NotificationManager::class.java)
    /** Other apps can open this one too, but not answer calls with it. */
    private val token = UUID.randomUUID().toString()
    private var shown = emptySet<String>()
    private var ringtone: Ringtone? = null

    init {
        val messages = NotificationChannel(MESSAGES, "Messages and mentions", NotificationManager.IMPORTANCE_HIGH)
        val calls = NotificationChannel(CALLS, "Calls", NotificationManager.IMPORTANCE_HIGH).apply {
            // The ringtone plays without a notification too.
            setSound(null, null)
            enableVibration(true)
            vibrationPattern = longArrayOf(0, 900, 900, 900, 900)
        }
        manager.createNotificationChannels(listOf(messages, calls))
    }

    fun alert(it: Notice) {
        val note = note(MESSAGES, it.title, it.server, it.scope).setAutoCancel(true)
            .setCategory(Notification.CATEGORY_MESSAGE)
        if (it.body.isNotEmpty()) note.setContentText(it.body)
        manager.notify(it.tag, MESSAGE, note.build())
    }

    fun calm(tag: String) = manager.cancel(tag, MESSAGE)

    /** Shows the calls that ring now, and no others any more. */
    fun follow(screen: Screen) {
        val calls = screen.ringing.filter { !it.quiet }
        val now = calls.map { it.id }.toSet()
        for (id in shown - now) manager.cancel(id, CALL)
        for (call in calls) if (call.id !in shown) manager.notify(call.id, CALL, note(call))
        shown = now
        // In voice, the client itself makes a softer sound.
        ring(calls.isNotEmpty() && !screen.voice.on)
    }

    private fun ring(on: Boolean) {
        if (on == (ringtone != null)) return
        ringtone?.stop()
        ringtone = null
        if (!on) return
        val uri = RingtoneManager.getActualDefaultRingtoneUri(app, RingtoneManager.TYPE_RINGTONE) ?: return
        ringtone = RingtoneManager.getRingtone(app, uri)?.apply {
            audioAttributes = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE).build()
            if (Build.VERSION.SDK_INT >= 28) isLooping = true
            play()
        }
    }

    private fun note(call: Ringing): Notification {
        val decline = intent(DECLINE, Decliner::class.java, call.server, call.scope)
        val declined = PendingIntent.getBroadcast(app, 0, decline, FLAGS)
        return note(CALLS, call.title, call.server, call.scope)
            .setCategory(Notification.CATEGORY_CALL)
            .setOngoing(true)
            .addAction(Notification.Action.Builder(null, "Decline", declined).build())
            .addAction(Notification.Action.Builder(null, "Answer", enter(ANSWER, call.server, call.scope)).build())
            .build()
    }

    private fun note(channel: String, title: String, server: String, scope: String) =
        Notification.Builder(app, channel).setSmallIcon(R.drawable.ic_voice).setContentTitle(title)
            .setContentIntent(enter(OPEN, server, scope))

    private fun enter(action: String, server: String, scope: String): PendingIntent {
        val intent = intent(action, NoticeActivity::class.java, server, scope)
        return PendingIntent.getActivity(app, 0, intent, FLAGS)
    }

    private fun intent(action: String, target: Class<*>, server: String, scope: String) =
        Intent(app, target).setAction(action)
            // Android tells them apart by this, but not by what follows.
            .setData(Uri.fromParts("place", "$server $scope", null))
            .putExtra(SERVER, server).putExtra(SCOPE, scope).putExtra(TOKEN, token)

    /** The server and scope that one of the intents is for. */
    fun placeOf(intent: Intent): Pair<String, String>? {
        if (intent.getStringExtra(TOKEN) != token) return null
        return (intent.getStringExtra(SERVER) ?: return null) to (intent.getStringExtra(SCOPE) ?: return null)
    }

    fun forward(note: Intent): Intent? {
        val server = note.getStringExtra(SERVER) ?: return null
        val scope = note.getStringExtra(SCOPE) ?: return null
        // After process death an old Answer may only open the conversation.
        val action = if (note.action == ANSWER && placeOf(note) != null) ANSWER else OPEN
        return intent(action, MainActivity::class.java, server, scope)
    }
}

/** Only an immutable notification intent can reach this private activity from outside the app. */
class NoticeActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        app.notices.forward(intent)?.let { startActivity(it) }
        finish()
    }
}

class Decliner : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val app = context.app
        val (server, scope) = app.notices.placeOf(intent) ?: return
        if (app.screen != null) app.phone.decline(server, scope)
    }
}
