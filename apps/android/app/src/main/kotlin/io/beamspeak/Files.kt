package io.beamspeak

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.media.ExifInterface
import android.media.MediaDataSource
import android.media.MediaMetadataRetriever
import android.net.Uri
import android.os.Build
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.util.LruCache
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.SnapshotStateList
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import io.beamspeak.core.Attachment
import io.beamspeak.core.FileState
import io.beamspeak.core.NewFile
import io.beamspeak.core.Place
import io.beamspeak.core.fileLimits
import io.beamspeak.core.mediaTypeOf
import io.beamspeak.core.mostPixels
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.nio.ByteBuffer
import kotlin.math.max
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** No phone shows more pixels at once. */
private const val VIEW_PIXELS = 4096
/** How many bytes of files to keep in memory, besides the last one. */
private const val KEPT = 64 shl 20
private const val PICTURES = 48 shl 20

/** Something that goes along with the next message, once it is read. */
class Attached(val name: String) {
    var content by mutableStateOf<NewFile?>(null)
    var picture by mutableStateOf<ImageBitmap?>(null)
}

/** The files that the user looks at, saves or is about to send. For the main thread. */
class Files(private val app: App) {
    private val states = mutableStateMapOf<String, FileState>()
    /** Those that are here, the last one last. */
    private val here = mutableListOf<String>()
    private val pictures = object : LruCache<String, ImageBitmap>(PICTURES) {
        override fun sizeOf(key: String, value: ImageBitmap) = 4 * value.width * value.height
    }
    private val drafts = mutableMapOf<Pair<String, String>, SnapshotStateList<Attached>>()
    private val scope: CoroutineScope = MainScope()

    /** What fills the screen. */
    var viewed by mutableStateOf<Attachment?>(null)
    /** What the user wants to save, once it is here. */
    var saving by mutableStateOf<Attachment?>(null)
        private set
    /** Whether the system asks already where to put that. */
    var asked = false
    /** Why something cannot go along. */
    var problem by mutableStateOf("")

    fun state(id: String) = states[id]

    fun data(id: String) = (states[id] as? FileState.Here)?.data

    /** Does no harm if it is on its way. */
    fun load(id: String) {
        if (data(id) == null) app.phone.loadFile(id)
    }

    fun loaded(id: String, state: FileState) {
        states[id] = state
        if (state is FileState.Gone && saving?.id == id) saving = null
        if (state !is FileState.Here) return
        here.remove(id)
        here.add(id)
        var size = here.sumOf { data(it)?.size ?: 0 }
        while (size > KEPT && here.size > 1) {
            val oldest = here.removeAt(0)
            size -= data(oldest)?.size ?: 0
            states.remove(oldest)
        }
    }

    fun picture(id: String): ImageBitmap? = pictures.get(id)

    /** Null if the phone cannot show it. */
    suspend fun decode(id: String, data: ByteArray): ImageBitmap? {
        pictures.get(id)?.let { return it }
        val picture = withContext(Dispatchers.Default) {
            decode(data, VIEW_PIXELS, mostPixels(data.size.toULong()).toLong())?.asImageBitmap()
        }
        return picture?.also { pictures.put(id, it) }
    }

    fun save(file: Attachment) {
        saving = file
        asked = false
        load(file.id)
    }

    /** Where to put it, or nothing if the user does not want it any more. */
    fun write(to: Uri?) {
        val data = saving?.let { data(it.id) }
        saving = null
        asked = false
        if (to == null) return
        scope.launch {
            val saved = withContext(Dispatchers.IO) {
                runCatching {
                    val out = app.contentResolver.openOutputStream(to) ?: throw IOException()
                    out.use { it.write(data ?: throw IOException()) }
                }.onFailure {
                    runCatching { DocumentsContract.deleteDocument(app.contentResolver, to) }
                }.isSuccess
            }
            Toast.makeText(app, if (saved) "Saved" else "It could not be saved.", Toast.LENGTH_SHORT).show()
        }
    }

    /** What goes along with the next message to this place. */
    fun attached(place: Place) = drafts.getOrPut(place.server to place.channel) { mutableStateListOf() }

    fun attach(place: Place, uris: List<Uri>) {
        problem = ""
        val attached = attached(place)
        for (uri in uris) scope.launch {
            val (name, size) = withContext(Dispatchers.IO) { runCatching { describe(uri) }.getOrNull() } ?: ("file" to 0L)
            val most = fileLimits().files.toInt()
            val trouble = if (attached.size >= most) "A message can have $most files"
            else app.phone.checkFile(name, size.toULong())
            if (trouble != null) {
                problem = trouble
                return@launch
            }
            val item = Attached(name)
            attached.add(item)
            val read = withContext(Dispatchers.IO) { runCatching { read(uri, name) }.getOrNull() }
            // Not every app says before how large it is.
            val reason = when (read) {
                null -> "$name cannot be read"
                else -> app.phone.checkFile(name, read.data.size.toULong())
            }
            if (read == null || reason != null) {
                problem = reason.orEmpty()
                attached.remove(item)
                return@launch
            }
            val picture = read.preview ?: read.data.takeIf { read.width > 0u && read.mediaType.startsWith("image/") }
            item.picture = withContext(Dispatchers.Default) { picture?.let { decode(it, 256)?.asImageBitmap() } }
            item.content = read
        }
    }

    private fun describe(uri: Uri): Pair<String, Long> {
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        app.contentResolver.query(uri, columns, null, null, null)?.use {
            if (it.moveToFirst()) return (it.getString(0) ?: "file") to (if (it.isNull(1)) 0 else it.getLong(1))
        }
        return (uri.lastPathSegment ?: "file") to 0
    }

    private fun read(uri: Uri, name: String): NewFile {
        val input = app.contentResolver.openInputStream(uri) ?: throw IOException()
        val data = input.use { it.upTo(fileLimits().bytes.toInt() + 1) }
        val type = app.contentResolver.getType(uri)?.takeIf { !it.endsWith("/*") } ?: mediaTypeOf(name)
        val file = NewFile(name, type, data, null, 0u, 0u, 0u)
        return when (type.substringBefore('/')) {
            "image" -> withPicture(file)
            "video", "audio" -> withLength(file)
            else -> file
        }
    }

    companion object {
        /** Whether there is a picture to paste. Looking at more would alert the user. */
        fun canPaste(context: Context) =
            context.getSystemService(ClipboardManager::class.java).primaryClipDescription?.hasMimeType("image/*") == true

        fun pasted(context: Context) = context.getSystemService(ClipboardManager::class.java).primaryClip?.uris().orEmpty()
    }
}

fun ClipData.uris() = (0 until itemCount).mapNotNull { getItemAt(it).uri }

private fun InputStream.upTo(most: Int): ByteArray {
    val out = ByteArrayOutputStream()
    val buffer = ByteArray(64 shl 10)
    while (out.size() < most) {
        val count = read(buffer)
        if (count < 0) break
        out.write(buffer, 0, count)
    }
    return out.toByteArray()
}

private fun withPicture(file: NewFile): NewFile {
    val size = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(file.data, 0, file.data.size, size)
    val picture = decode(file.data, fileLimits().previewPixels.toInt())
    if (picture == null || size.outWidth <= 0) return file
    // Photos are often stored on their side.
    val turned = (picture.width > picture.height) != (size.outWidth > size.outHeight) && picture.width != picture.height
    val (width, height) = if (turned) size.outHeight to size.outWidth else size.outWidth to size.outHeight
    val isSmall = file.data.size <= fileLimits().previewBytes.toInt()
    return file.copy(
        width = width.toUInt(), height = height.toUInt(), preview = if (isSmall) null else preview(picture),
    )
}

private fun withLength(file: NewFile): NewFile {
    val media = MediaMetadataRetriever()
    try {
        media.setDataSource(Bytes(file.data))
        fun number(key: Int) = media.extractMetadata(key)?.toUIntOrNull() ?: 0u
        val length = number(MediaMetadataRetriever.METADATA_KEY_DURATION)
        val frame = if (file.mediaType.startsWith("video/")) media.frameAtTime else null
        if (frame == null) return file.copy(durationMs = length)
        val most = fileLimits().previewPixels.toInt()
        val scale = minOf(1f, most / max(frame.width, frame.height).toFloat())
        val small = Bitmap.createScaledBitmap(
            frame, max(1, (frame.width * scale).toInt()), max(1, (frame.height * scale).toInt()), true,
        )
        return file.copy(
            durationMs = length, width = frame.width.toUInt(), height = frame.height.toUInt(), preview = preview(small),
        )
    } catch (_: RuntimeException) {
        return file
    } finally {
        media.release()
    }
}

/** Without transparency, so on white. */
private fun preview(picture: Bitmap): ByteArray? {
    val flat = Bitmap.createBitmap(picture.width, picture.height, Bitmap.Config.ARGB_8888)
    flat.eraseColor(android.graphics.Color.WHITE)
    Canvas(flat).drawBitmap(picture, 0f, 0f, null)
    val tries = sequenceOf(80, 60, 40, 20).map { quality ->
        ByteArrayOutputStream().also { flat.compress(Bitmap.CompressFormat.JPEG, quality, it) }.toByteArray()
    }
    return tries.firstOrNull { it.size <= fileLimits().previewBytes.toInt() }
}

/** The right way up, with at most so many pixels on each side, unless it has more than so many in all. */
private fun decode(data: ByteArray, most: Int, limit: Long = Long.MAX_VALUE): Bitmap? = runCatching {
    fun check(width: Int, height: Int) {
        if (width.toLong() * height > limit) throw IOException()
    }
    if (Build.VERSION.SDK_INT >= 28) {
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(data))) { decoder, info, _ ->
            check(info.size.width, info.size.height)
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            val scale = most / max(info.size.width, info.size.height).toFloat()
            if (scale < 1) decoder.setTargetSize(
                max(1, (info.size.width * scale).toInt()), max(1, (info.size.height * scale).toInt()),
            )
        }
    } else {
        val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(data, 0, data.size, options)
        check(options.outWidth, options.outHeight)
        options.inSampleSize = 1
        while (max(options.outWidth, options.outHeight) / options.inSampleSize > most) options.inSampleSize *= 2
        options.inJustDecodeBounds = false
        BitmapFactory.decodeByteArray(data, 0, data.size, options)?.let { upright(it, data) }
    }
}.getOrNull()

private fun upright(picture: Bitmap, data: ByteArray): Bitmap {
    val exif = runCatching { ExifInterface(ByteArrayInputStream(data)) }.getOrNull() ?: return picture
    val turn = Matrix()
    when (exif.getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)) {
        ExifInterface.ORIENTATION_ROTATE_90 -> turn.postRotate(90f)
        ExifInterface.ORIENTATION_ROTATE_180 -> turn.postRotate(180f)
        ExifInterface.ORIENTATION_ROTATE_270 -> turn.postRotate(270f)
        else -> return picture
    }
    return Bitmap.createBitmap(picture, 0, 0, picture.width, picture.height, turn, true)
}

/** Plays from memory, so that nothing is left on the phone. */
class Bytes(private val data: ByteArray) : MediaDataSource() {
    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
        if (position >= data.size) return -1
        val from = position.toInt()
        val count = minOf(size, data.size - from)
        data.copyInto(buffer, offset, from, from + count)
        return count
    }

    override fun getSize() = data.size.toLong()

    override fun close() {}
}
