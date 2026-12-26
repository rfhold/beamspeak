package io.beamspeak

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.Settings
import android.speech.RecognitionListener
import android.speech.RecognitionService
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.system.Os
import androidx.annotation.RequiresApi
import androidx.core.content.edit
import io.beamspeak.core.Problem
import io.beamspeak.core.Speech
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

private const val RATE = 16_000
/** From fcntl.h, which Android does not name. */
private const val F_SETPIPE_SZ = 1031
private const val PATIENCE_S = 15L

/** Who recognizes speech on this phone. */
sealed interface Recognition {
    /** Android's own, which works without a network. */
    data object OnDevice : Recognition

    /** The one that the user chose in Android's settings. */
    data class Chosen(val component: ComponentName, val name: String, val online: Boolean) : Recognition

    data class Missing(val reason: String) : Recognition
}

/** Captions of what the user says, by the phone's own speech recognition. */
class PhoneSpeech(private val context: Context) : Speech {
    private val main = Handler(Looper.getMainLooper())
    private val choices = context.getSharedPreferences("captions", Context.MODE_PRIVATE)
    private var hearing: Hearing? = null

    fun recognition(): Recognition {
        if (Build.VERSION.SDK_INT < 33) return Recognition.Missing("captions need Android 13")
        if (SpeechRecognizer.isOnDeviceRecognitionAvailable(context)) return Recognition.OnDevice
        val chosen = runCatching {
            Settings.Secure.getString(context.contentResolver, "voice_recognition_service")
        }.getOrNull()
        val component = chosen?.let(ComponentName::unflattenFromString) ?: only()
            ?: return Recognition.Missing("this phone has no speech recognition")
        val packages = context.packageManager
        val name = runCatching {
            packages.getApplicationLabel(packages.getApplicationInfo(component.packageName, 0)).toString()
        }.getOrDefault(component.packageName)
        val online = packages.checkPermission(android.Manifest.permission.INTERNET, component.packageName) ==
            PackageManager.PERMISSION_GRANTED
        return Recognition.Chosen(component, name, online)
    }

    private fun only(): ComponentName? {
        val services = context.packageManager.queryIntentServices(Intent(RecognitionService.SERVICE_INTERFACE), 0)
        return services.singleOrNull()?.serviceInfo?.let { ComponentName(it.packageName, it.name) }
    }

    /** Whether the user has to agree, as it could send what they say elsewhere. */
    fun needsConsent(it: Recognition) =
        it is Recognition.Chosen && it.online && choices.getString("trusted", null) != it.component.packageName

    fun trust(it: Recognition.Chosen) = choices.edit { putString("trusted", it.component.packageName) }

    override fun begin() {
        val recognition = recognition()
        if (recognition is Recognition.Missing) throw Problem.Failed(recognition.reason)
        if (needsConsent(recognition)) throw Problem.Failed("turn captions on again to allow them")
        if (Build.VERSION.SDK_INT >= 33) hearing = Hearing(context, main, recognition)
    }

    override fun hear(samples: List<Float>): String? = hearing?.let {
        it.hear(samples)
        it.news()
    }

    override fun finish(): String = try {
        hearing?.finish().orEmpty()
    } finally {
        cancel()
    }

    override fun cancel() {
        hearing?.close()
        hearing = null
    }
}

/** One utterance. */
@RequiresApi(33)
private class Hearing(context: Context, private val main: Handler, recognition: Recognition) : RecognitionListener {
    private val pcm = LinkedBlockingQueue<ByteArray>()
    private val done = CountDownLatch(1)
    private lateinit var recognizer: SpeechRecognizer
    private val writer: Thread

    @Volatile private var settled = ""
    @Volatile private var guess = ""
    @Volatile private var problem: String? = null
    private var told = ""

    init {
        val (read, write) = ParcelFileDescriptor.createPipe()
        // Small, so that a service that does not listen to it is noticed.
        runCatching { Os.fcntlInt(write.fileDescriptor, F_SETPIPE_SZ, 4096) }
        val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE, Locale.getDefault().toLanguageTag())
            .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            .putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, true)
            .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE, read)
            .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
            .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_SAMPLING_RATE, RATE)
            .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_CHANNEL_COUNT, 1)
            .putExtra(RecognizerIntent.EXTRA_SEGMENTED_SESSION, RecognizerIntent.EXTRA_AUDIO_SOURCE)
        main.post {
            recognizer = when (recognition) {
                is Recognition.Chosen -> SpeechRecognizer.createSpeechRecognizer(context, recognition.component)
                else -> SpeechRecognizer.createOnDeviceSpeechRecognizer(context)
            }
            recognizer.setRecognitionListener(this)
            recognizer.startListening(intent)
        }
        writer = thread(name = "speech") {
            ParcelFileDescriptor.AutoCloseOutputStream(write).use { out ->
                try {
                    while (true) {
                        val next = pcm.take()
                        if (next.isEmpty()) break
                        out.write(next)
                    }
                } catch (_: IOException) {
                    // It has heard enough.
                } catch (_: InterruptedException) {
                }
            }
            read.close()
        }
    }

    fun hear(samples: List<Float>) {
        val bytes = ByteBuffer.allocate(samples.size * 2).order(ByteOrder.LITTLE_ENDIAN)
        for (sample in samples) bytes.putShort((sample.coerceIn(-1f, 1f) * Short.MAX_VALUE).toInt().toShort())
        pcm.put(bytes.array())
    }

    /** The text so far, if it is another one. */
    fun news(): String? {
        problem?.let { throw Problem.Failed(it) }
        val now = text()
        if (now == told) return null
        told = now
        return now
    }

    private fun text() = listOf(settled, guess).filter { it.isNotBlank() }.joinToString(" ")

    fun finish(): String {
        pcm.put(ByteArray(0))
        if (!done.await(PATIENCE_S, TimeUnit.SECONDS)) {
            throw Problem.Failed(
                if (writer.isAlive) "this phone's speech recognition does not take sound from other apps"
                else "this phone's speech recognition does not answer",
            )
        }
        problem?.let { throw Problem.Failed(it) }
        return text()
    }

    fun close() {
        writer.interrupt()
        main.post { recognizer.destroy() }
    }

    private fun best(results: Bundle?) =
        results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty().trim()

    private fun settle(results: Bundle?) {
        val text = best(results).ifEmpty { guess }
        guess = ""
        settled = listOf(settled, text).filter { it.isNotBlank() }.joinToString(" ")
    }

    override fun onPartialResults(partial: Bundle?) {
        best(partial).let { if (it.isNotEmpty()) guess = it }
    }

    override fun onSegmentResults(segment: Bundle) = settle(segment)
    override fun onEndOfSegmentedSession() = done.countDown()

    override fun onResults(results: Bundle?) {
        settle(results)
        done.countDown()
    }

    override fun onError(error: Int) {
        problem = when (error) {
            // Nothing that sounded like words.
            SpeechRecognizer.ERROR_NO_MATCH, SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> null
            SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED, SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE ->
                "speech recognition lacks ${Locale.getDefault().displayLanguage}; add it in Android's settings"
            SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> "the speech recognition may not use the microphone"
            SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_NETWORK_TIMEOUT -> "speech recognition needs a network"
            else -> "speech recognition failed ($error)"
        }
        done.countDown()
    }

    override fun onReadyForSpeech(params: Bundle?) = Unit
    override fun onBeginningOfSpeech() = Unit
    override fun onRmsChanged(rmsdB: Float) = Unit
    override fun onBufferReceived(buffer: ByteArray?) = Unit
    override fun onEndOfSpeech() = Unit
    override fun onEvent(eventType: Int, params: Bundle?) = Unit
}
