package io.beamspeak

import android.graphics.Bitmap
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import androidx.activity.result.ActivityResult
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import com.sun.jna.Pointer
import io.beamspeak.core.Share
import io.beamspeak.core.ShareId
import io.beamspeak.core.Still
import java.util.concurrent.atomic.AtomicBoolean

/** What people in voice show each other: the pictures that arrive, and what this phone captures. */
class Shares(private val app: App) {
    private val pictures = mutableStateMapOf<ShareId, ImageBitmap>()

    // The rest of what pictures need belongs to one thread.
    private val reels = mutableMapOf<ShareId, Reel>()
    private val worker = Handler(HandlerThread("pictures").apply { start() }.looper)
    private val main = Handler(Looper.getMainLooper())
    private val waiting = AtomicBoolean()

    @Volatile private var wanted = emptyList<ShareId>()

    /** Nobody sees them while another app is in front. */
    @Volatile var visible = false
        set(value) {
            field = value
            if (value) changed()
        }

    /** The camera that the user shares, if any. */
    private var camera: CameraCapture? = null

    fun picture(id: ShareId) = pictures[id]

    fun follow(shares: List<Share>) {
        val now = shares.map { it.id }
        if (now == wanted) return
        wanted = now
        changed()
    }

    // Whatever comes while one is copied is copied once.
    fun changed() {
        if (!waiting.getAndSet(true)) worker.post(::copy)
    }

    private fun copy() {
        waiting.set(false)
        val ids = if (visible) wanted else emptyList()
        for (id in reels.keys - ids.toSet()) reels.remove(id)?.last?.close()
        for (id in ids) {
            val still = app.phone.picture(id)
            if (still == null) {
                reels.remove(id)?.last?.close()
                continue
            }
            val reel = reels.getOrPut(id, ::Reel)
            // As long as the last one exists, no other has its address.
            if (reel.last?.address() == still.address()) {
                still.close()
                continue
            }
            val bitmap = reel.take(still)
            // A new object each time, so that it is drawn again.
            main.post { pictures[id] = bitmap.asImageBitmap() }
        }
        val left = reels.keys.toSet()
        main.post { pictures.keys.retainAll(left) }
    }

    fun shareScreen(allowed: ActivityResult) {
        val capture = ScreenCapture(app, allowed)
        capture.film = app.phone.share(false, ScreenCapture.hasSound(app), capture)
        capture.begin()
    }

    fun shareCamera() {
        val capture = CameraCapture(app)
        capture.film = app.phone.share(true, false, capture)
        capture.begin()
        camera = capture
    }

    fun flipCamera() = camera?.flip()
}

/** The last pictures of one share. */
private class Reel {
    var last: Still? = null
    // The screen may still be drawing the one before.
    private val bitmaps = arrayOfNulls<Bitmap>(3)
    private var next = 0

    fun take(still: Still): Bitmap {
        val (width, height) = still.width().toInt() to still.height().toInt()
        next = (next + 1) % bitmaps.size
        val old = bitmaps[next]?.takeIf { it.width == width && it.height == height }
        val bitmap = old ?: Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).also { bitmaps[next] = it }
        bitmap.copyPixelsFromBuffer(Pointer(still.address().toLong()).getByteBuffer(0, still.length().toLong()))
        last?.close()
        last = still
        return bitmap
    }
}
