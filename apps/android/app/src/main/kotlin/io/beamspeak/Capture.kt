package io.beamspeak

import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.graphics.ImageFormat
import android.graphics.PixelFormat
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.Image
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.util.DisplayMetrics
import android.util.Range
import android.util.Size
import android.view.Display
import android.view.Surface
import androidx.activity.result.ActivityResult
import com.sun.jna.Native
import com.sun.jna.Pointer
import io.beamspeak.core.Plane
import io.beamspeak.core.ShareFilm
import io.beamspeak.core.ShareSource
import io.beamspeak.core.shareSize
import java.nio.ByteBuffer
import kotlin.concurrent.thread

private const val RATE = 48_000
/** Pictures that wait to be read. */
private const val WAITING = 3

private fun ByteBuffer.address() = Pointer.nativeValue(Native.getDirectBufferPointer(this)).toULong()

/** Something that the user shares. All of its work happens on one thread. */
abstract class Capture(name: String) : ShareSource {
    lateinit var film: ShareFilm
    protected val handler = Handler(HandlerThread(name).apply { start() }.looper)
    /** Only for that thread. */
    protected var stopped = false
        private set

    /** To be called once [film] is there. */
    fun begin() {
        handler.post {
            // The client may not want it at all.
            if (!stopped) runCatching(::open).onFailure { film.end() }
        }
    }

    final override fun stop() {
        handler.post {
            stopped = true
            runCatching(::close)
            handler.looper.quitSafely()
        }
    }

    protected abstract fun open()

    protected abstract fun close()

    /** Hands on the latest picture, if anyone wants it. */
    protected fun read(reader: ImageReader, show: (Image) -> Unit) {
        // It fails for one that was just closed.
        val image = runCatching { reader.acquireLatestImage() }.getOrNull() ?: return
        image.use { if (!stopped) show(it) }
    }
}

/** The whole screen or one app, whichever the user chose in the system's dialog. */
class ScreenCapture(private val context: Context, private val allowed: ActivityResult) : Capture("screen") {
    private val displays = context.getSystemService(DisplayManager::class.java)
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var reader: ImageReader? = null
    private var sound: AudioRecord? = null
    private var density = DisplayMetrics.DENSITY_DEFAULT

    private val ended = object : MediaProjection.Callback() {
        override fun onStop() = film.end()

        override fun onCapturedContentResize(width: Int, height: Int) = resize(width, height)
    }

    /** Older versions do not say how large the content is. */
    private val turned = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(id: Int) = Unit
        override fun onDisplayRemoved(id: Int) = Unit
        override fun onDisplayChanged(id: Int) {
            if (id == Display.DEFAULT_DISPLAY) whole().let { resize(it.widthPixels, it.heightPixels) }
        }
    }

    @Suppress("DEPRECATION")
    private fun whole() = DisplayMetrics().also { displays.getDisplay(Display.DEFAULT_DISPLAY).getRealMetrics(it) }

    override fun open() {
        val manager = context.getSystemService(MediaProjectionManager::class.java)
        val projection = manager.getMediaProjection(allowed.resultCode, allowed.data!!) ?: return film.end()
        this.projection = projection
        projection.registerCallback(ended, handler)
        val whole = whole()
        density = whole.densityDpi
        val size = shareSize(whole.widthPixels.toUInt(), whole.heightPixels.toUInt())
        val reader = reader(size.width.toInt(), size.height.toInt())
        display = projection.createVirtualDisplay(
            "BeamSpeak", reader.width, reader.height, density,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, reader.surface, null, handler,
        )
        if (Build.VERSION.SDK_INT < 34) displays.registerDisplayListener(turned, handler)
        if (hasSound(context)) runCatching { listen(projection) }
    }

    private fun reader(width: Int, height: Int): ImageReader {
        val reader = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, WAITING)
        reader.setOnImageAvailableListener({ read(it, ::show) }, handler)
        this.reader = reader
        return reader
    }

    private fun show(image: Image) {
        val plane = image.planes[0]
        val pixels = plane.buffer
        film.show(
            pixels.address(), pixels.capacity().toULong(), plane.rowStride.toUInt(),
            image.width.toUInt(), image.height.toUInt(), 0u,
        )
    }

    private fun resize(width: Int, height: Int) {
        val display = display ?: return
        val size = shareSize(width.toUInt(), height.toUInt())
        val old = reader
        if (stopped || old?.width == size.width.toInt() && old.height == size.height.toInt()) return
        val new = reader(size.width.toInt(), size.height.toInt())
        display.resize(new.width, new.height, density)
        display.surface = new.surface
        old?.close()
    }

    /** What other apps play, as far as they allow it, but not the people in voice. */
    @SuppressLint("MissingPermission", "NewApi")
    private fun listen(projection: MediaProjection) {
        val from = AudioPlaybackCaptureConfiguration.Builder(projection)
            .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
            .addMatchingUsage(AudioAttributes.USAGE_GAME)
            .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
            .build()
        val format = AudioFormat.Builder().setSampleRate(RATE)
            .setChannelMask(AudioFormat.CHANNEL_IN_MONO).setEncoding(AudioFormat.ENCODING_PCM_FLOAT).build()
        val record = AudioRecord.Builder().setAudioFormat(format).setAudioPlaybackCaptureConfig(from).build()
        sound = record
        record.startRecording()
        thread(name = "screen sound") {
            val samples = FloatArray(RATE / 50)
            while (true) {
                val count = record.read(samples, 0, samples.size, AudioRecord.READ_BLOCKING)
                if (count <= 0) break
                film.play(samples.take(count))
            }
            record.release()
        }
    }

    override fun close() {
        displays.unregisterDisplayListener(turned)
        // Its thread sees that and lets go of it.
        // It may be gone already, if it could not go on.
        runCatching { sound?.stop() }
        display?.release()
        projection?.unregisterCallback(ended)
        projection?.stop()
        reader?.close()
    }

    companion object {
        /** It takes the same permission as the microphone. */
        fun hasSound(context: Context) = Build.VERSION.SDK_INT >= 29 && context.mayRecord()
    }
}

/** What a camera sees, upright. The first is the one that looks at the user. */
class CameraCapture(private val context: Context) : Capture("camera") {
    private val manager = context.getSystemService(CameraManager::class.java)
    private val displays = context.getSystemService(DisplayManager::class.java)
    private var id = cameras(manager).firstOrNull()
    private var camera: CameraDevice? = null
    private var reader: ImageReader? = null
    private var about: CameraCharacteristics? = null

    /** Goes on with another camera, if there is one. */
    fun flip() {
        handler.post {
            val all = cameras(manager)
            if (stopped || all.size < 2) return@post
            id = all[(all.indexOf(id) + 1) % all.size]
            close()
            runCatching(::open).onFailure { film.end() }
        }
    }

    @SuppressLint("MissingPermission")
    override fun open() {
        val id = id ?: return film.end()
        val about = manager.getCameraCharacteristics(id)
        this.about = about
        val sizes = about[CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP]!!
            .getOutputSizes(ImageFormat.YUV_420_888)
        val size = sizes.filter { it.width <= 1280 && it.height <= 960 }
            .maxWithOrNull(compareBy<Size> { it.width * 9 == it.height * 16 && it.width >= 640 }.thenBy { it.width * it.height })
            ?: sizes.minBy { it.width * it.height }
        val reader = ImageReader.newInstance(size.width, size.height, ImageFormat.YUV_420_888, WAITING)
        reader.setOnImageAvailableListener({ read(it, ::show) }, handler)
        this.reader = reader
        manager.openCamera(id, object : CameraDevice.StateCallback() {
            override fun onOpened(device: CameraDevice) {
                if (stopped || reader !== this@CameraCapture.reader) return device.close()
                camera = device
                runCatching { film(device, reader.surface, about) }.onFailure { film.end() }
            }

            // Another app can take it away.
            override fun onDisconnected(device: CameraDevice) = lost(device)

            override fun onError(device: CameraDevice, error: Int) = lost(device)

            private fun lost(device: CameraDevice) {
                device.close()
                if (reader === this@CameraCapture.reader) film.end()
            }
        }, handler)
    }

    @Suppress("DEPRECATION")
    private fun film(device: CameraDevice, surface: Surface, about: CameraCharacteristics) {
        val request = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD)
        request.addTarget(surface)
        // It may take longer for each picture in the dark.
        val rates = about[CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES].orEmpty()
        val rate = rates.filter { it.upper == 30 }.minByOrNull(Range<Int>::getLower)
        if (rate != null) request[CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE] = rate
        device.createCaptureSession(listOf(surface), object : CameraCaptureSession.StateCallback() {
            override fun onConfigured(session: CameraCaptureSession) {
                // It fails if the camera was closed just now.
                runCatching { session.setRepeatingRequest(request.build(), null, handler) }
            }

            override fun onConfigureFailed(session: CameraCaptureSession) = film.end()
        }, handler)
    }

    private fun show(image: Image) {
        val planes = image.planes.map {
            Plane(it.buffer.address(), it.buffer.capacity().toULong(), it.rowStride.toUInt(), it.pixelStride.toUInt())
        }
        film.showPlanes(planes, image.width.toUInt(), image.height.toUInt(), quarters().toUInt())
    }

    /** How far to turn pictures clockwise, as nobody holds the phone the way its camera is built in. */
    private fun quarters(): Int {
        val built = (about?.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0) / 90
        // Counted in quarters, too.
        val held = displays.getDisplay(Display.DEFAULT_DISPLAY).rotation
        val sign = if (about?.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT) 1 else -1
        return (built + sign * held + 4) % 4
    }

    override fun close() {
        camera?.close()
        camera = null
        reader?.close()
        reader = null
    }

    companion object {
        private fun cameras(manager: CameraManager): List<String> {
            val facing = { id: String -> manager.getCameraCharacteristics(id)[CameraCharacteristics.LENS_FACING] }
            val all = manager.cameraIdList.groupBy(facing)
            val sides = listOf(CameraCharacteristics.LENS_FACING_FRONT, CameraCharacteristics.LENS_FACING_BACK)
            val known = sides.mapNotNull { all[it]?.firstOrNull() }
            return known.ifEmpty { manager.cameraIdList.toList() }
        }

        fun canFlip(context: Context) =
            runCatching { cameras(context.getSystemService(CameraManager::class.java)).size > 1 }.getOrDefault(false)
    }
}

fun ActivityResult.isAllowed() = resultCode == Activity.RESULT_OK && data != null
