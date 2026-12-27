package io.beamspeak

import android.Manifest.permission.RECORD_AUDIO
import android.app.Application
import android.content.Context
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import io.beamspeak.core.Line
import io.beamspeak.core.Listener
import io.beamspeak.core.Phone
import io.beamspeak.core.Screen
import java.util.concurrent.atomic.AtomicBoolean

/** Owns the client, which lives as long as the process. */
class App : Application(), Listener {
    lateinit var phone: Phone
        private set
    lateinit var speech: PhoneSpeech
        private set
    var screen by mutableStateOf<Screen?>(null)
        private set
    var log by mutableStateOf(emptyList<Line>())
        private set

    private val main = Handler(Looper.getMainLooper())
    private val waiting = AtomicBoolean()

    override fun onCreate() {
        super.onCreate()
        speech = PhoneSpeech(this)
        openProfile()
    }

    fun openProfile() {
        if (this::phone.isInitialized) return
        try {
            val seed = DeviceKey.load(filesDir.toPath())
            try {
                phone = Phone(filesDir.path, seed, PhoneSound(this), speech, this)
            } finally {
                seed.fill(0)
            }
        } catch (_: Exception) {
            return
        }
        look()
    }

    // Many changes at once are drawn once.
    override fun changed() {
        if (!waiting.getAndSet(true)) main.post(::look)
    }

    private fun look() {
        waiting.set(false)
        val now = phone.screen()
        val before = screen
        screen = now
        if (now.logVersion != before?.logVersion || now.place != before.place) log = phone.log()
        if (now.voice.on) VoiceService.show(this) else VoiceService.stop(this)
    }
}

val Context.app get() = applicationContext as App

fun Context.mayRecord() = checkSelfPermission(RECORD_AUDIO) == PERMISSION_GRANTED
