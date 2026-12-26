package io.beamspeak

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioFormat.CHANNEL_IN_MONO
import android.media.AudioFormat.CHANNEL_OUT_STEREO
import android.media.AudioFormat.ENCODING_PCM_FLOAT
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder.AudioSource
import android.media.audiofx.AcousticEchoCanceler
import android.os.Build
import android.os.Handler
import android.os.Looper
import io.beamspeak.core.Problem
import io.beamspeak.core.Sound
import io.beamspeak.core.SoundLine
import java.util.concurrent.LinkedBlockingQueue
import kotlin.concurrent.thread

private const val RATE = 48_000
private const val FRAME = RATE / 50

/** The microphone and the speakers, as in a phone call. */
class PhoneSound(private val context: Context) : Sound {
    private val manager = context.getSystemService(AudioManager::class.java)
    private var microphone: Recording? = null
    private var speaker: Playing? = null

    override fun openMicrophone(line: SoundLine) {
        if (!context.mayRecord()) throw Problem.Failed("BeamSpeak may not use the microphone")
        closeMicrophone()
        microphone = Recording(line)
    }

    override fun closeMicrophone() {
        microphone?.close()
        microphone = null
    }

    override fun openSpeaker(line: SoundLine) {
        closeSpeaker()
        speaker = Playing(line, manager)
    }

    override fun closeSpeaker() {
        speaker?.close()
        speaker = null
    }

    override fun play(samples: List<Float>) {
        speaker?.queue?.put(samples.toFloatArray())
    }
}

@SuppressLint("MissingPermission")
private class Recording(line: SoundLine) {
    private val record: AudioRecord
    private var echo: AcousticEchoCanceler? = null
    @Volatile private var open = true
    private val reader: Thread

    init {
        val least = AudioRecord.getMinBufferSize(RATE, CHANNEL_IN_MONO, ENCODING_PCM_FLOAT)
        // This source also removes echo and noise.
        record = AudioRecord(
            AudioSource.VOICE_COMMUNICATION, RATE, CHANNEL_IN_MONO, ENCODING_PCM_FLOAT,
            maxOf(least, FRAME * Float.SIZE_BYTES * 4),
        )
        if (record.state != AudioRecord.STATE_INITIALIZED) {
            record.release()
            throw Problem.Failed("the microphone does not open")
        }
        if (AcousticEchoCanceler.isAvailable()) {
            echo = AcousticEchoCanceler.create(record.audioSessionId)?.apply { enabled = true }
        }
        record.startRecording()
        reader = thread(name = "microphone", priority = Thread.MAX_PRIORITY) {
            val samples = FloatArray(FRAME / 2)
            while (open) {
                val count = record.read(samples, 0, samples.size, AudioRecord.READ_BLOCKING)
                if (count > 0) line.recorded(samples.take(count))
                else if (open) {
                    line.failed("the microphone stopped")
                    break
                }
            }
        }
    }

    fun close() {
        open = false
        runCatching { record.stop() }
        reader.join()
        echo?.release()
        record.release()
    }
}

private class Playing(line: SoundLine, private val manager: AudioManager) {
    val queue = LinkedBlockingQueue<FloatArray>()
    private val track: AudioTrack
    private val writer: Thread
    private val devices = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>) = choose()
        override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>) = choose()
    }

    init {
        val format = AudioFormat.Builder()
            .setSampleRate(RATE).setChannelMask(CHANNEL_OUT_STEREO).setEncoding(ENCODING_PCM_FLOAT).build()
        val attributes = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build()
        val least = AudioTrack.getMinBufferSize(RATE, CHANNEL_OUT_STEREO, ENCODING_PCM_FLOAT)
        track = AudioTrack.Builder()
            .setAudioFormat(format).setAudioAttributes(attributes)
            .setBufferSizeInBytes(maxOf(least, FRAME * 2 * Float.SIZE_BYTES * 2))
            .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
            .build()
        manager.mode = AudioManager.MODE_IN_COMMUNICATION
        manager.registerAudioDeviceCallback(devices, Handler(Looper.getMainLooper()))
        choose()
        track.play()
        writer = thread(name = "speaker", priority = Thread.MAX_PRIORITY) {
            while (true) {
                val samples = queue.take()
                if (samples.isEmpty()) break
                val written = track.write(samples, 0, samples.size, AudioTrack.WRITE_BLOCKING)
                if (written < 0) {
                    line.failed("the speaker stopped")
                    break
                }
                line.played()
            }
        }
    }

    /** Headphones if there are any, or else the loudspeaker, not the earpiece. */
    private fun choose() {
        if (Build.VERSION.SDK_INT >= 31) {
            val devices = manager.availableCommunicationDevices.filter { it.type in PREFERRED }
            val best = devices.minByOrNull { PREFERRED.indexOf(it.type) }
            if (best != null) manager.setCommunicationDevice(best)
        } else {
            val attached = manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS).map { it.type }
            val bluetooth = AudioDeviceInfo.TYPE_BLUETOOTH_SCO in attached
            @Suppress("DEPRECATION")
            if (bluetooth) manager.startBluetoothSco()
            @Suppress("DEPRECATION")
            manager.isSpeakerphoneOn = !bluetooth && attached.none { it in WIRED }
        }
    }

    fun close() {
        queue.clear()
        queue.put(FloatArray(0))
        runCatching { track.pause() }
        runCatching { track.flush() }
        writer.join(500)
        track.release()
        manager.unregisterAudioDeviceCallback(devices)
        if (Build.VERSION.SDK_INT >= 31) manager.clearCommunicationDevice()
        else {
            @Suppress("DEPRECATION")
            manager.stopBluetoothSco()
            @Suppress("DEPRECATION")
            manager.isSpeakerphoneOn = false
        }
        manager.mode = AudioManager.MODE_NORMAL
    }

    companion object {
        val WIRED = listOf(
            AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
            AudioDeviceInfo.TYPE_USB_HEADSET,
        )
        val PREFERRED = listOf(
            AudioDeviceInfo.TYPE_BLE_HEADSET, AudioDeviceInfo.TYPE_BLUETOOTH_SCO, AudioDeviceInfo.TYPE_HEARING_AID,
        ) + WIRED + AudioDeviceInfo.TYPE_BUILTIN_SPEAKER
    }
}
