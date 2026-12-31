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
import android.widget.Toast
import androidx.compose.foundation.layout.Box
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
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
    var preferredInput by mutableStateOf<Int?>(null)
        private set
    private var speaker: Playing? = null

    @Synchronized
    override fun openMicrophone(line: SoundLine) {
        if (!context.mayRecord()) throw Problem.Failed("BeamSpeak may not use the microphone")
        closeMicrophone()
        val input = preferredInput?.let { id ->
            manager.getDevices(AudioManager.GET_DEVICES_INPUTS).firstOrNull { it.id == id }
                ?: throw Problem.Failed("Selected microphone disconnected. Choose another microphone or System default.")
        }
        microphone = Recording(line, input)
    }

    @Synchronized
    override fun closeMicrophone() {
        microphone?.close()
        microphone = null
    }

    @Synchronized
    fun prefer(input: AudioDeviceInfo?): Boolean {
        if (microphone?.record?.setPreferredDevice(input) == false) return false
        preferredInput = input?.id
        return true
    }

    @Synchronized
    fun currentInput() = microphone?.record?.routedDevice?.id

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

@Composable
internal fun MicrophonePicker(sound: PhoneSound) {
    val context = LocalContext.current
    val manager = context.getSystemService(AudioManager::class.java)
    var inputs by remember { mutableStateOf(emptyList<AudioDeviceInfo>()) }
    var expanded by remember { mutableStateOf(false) }
    var active by remember { mutableStateOf<Int?>(null) }
    DisposableEffect(manager) {
        val devices = object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>) = refresh()
            override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>) = refresh()
            fun refresh() {
                inputs = manager.getDevices(AudioManager.GET_DEVICES_INPUTS).filter {
                    when (it.type) {
                        AudioDeviceInfo.TYPE_BUILTIN_MIC, AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
                        AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_BLE_HEADSET,
                        AudioDeviceInfo.TYPE_USB_DEVICE, AudioDeviceInfo.TYPE_USB_HEADSET -> true
                        else -> false
                    }
                }
                active = sound.currentInput()
            }
        }
        manager.registerAudioDeviceCallback(devices, Handler(Looper.getMainLooper()))
        onDispose { manager.unregisterAudioDeviceCallback(devices) }
    }
    val preferred = sound.preferredInput
    if ((inputs.size < 2 && preferred == null) || !context.mayRecord()) return
    fun choose(input: AudioDeviceInfo?) {
        expanded = false
        if (!runCatching { sound.prefer(input) }.getOrDefault(false)) {
            Toast.makeText(context, "Could not switch microphones.", Toast.LENGTH_SHORT).show()
        }
    }
    Box {
        IconButton({ active = sound.currentInput(); expanded = true }) {
            Sign(Glyph.More, "Choose microphone", Muted)
        }
        DropdownMenu(expanded, { expanded = false }) {
            DropdownMenuItem(text = { Text("System default") }, onClick = { choose(null) })
            for (input in inputs) {
                val name = if (input.type == AudioDeviceInfo.TYPE_BUILTIN_MIC) "Built-in microphone" else input.productName
                val label = "$name (${input.id})" + when (input.id) {
                    active -> " · In use"
                    preferred -> " · Selected"
                    else -> ""
                }
                DropdownMenuItem(text = { Text(label) }, onClick = { choose(input) })
            }
        }
    }
}

@SuppressLint("MissingPermission")
private class Recording(line: SoundLine, input: AudioDeviceInfo?) {
    val record: AudioRecord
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
        if (input != null && !runCatching { record.setPreferredDevice(input) }.getOrDefault(false)) {
            record.release()
            throw Problem.Failed("Cannot use the selected microphone. Choose another microphone or System default.")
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
