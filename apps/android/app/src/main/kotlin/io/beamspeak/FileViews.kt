package io.beamspeak

import android.content.Intent
import android.graphics.SurfaceTexture
import android.media.AudioAttributes
import android.media.MediaPlayer
import android.view.Surface
import android.view.TextureView
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts.OpenMultipleDocuments
import androidx.activity.result.contract.ActivityResultContracts.PickMultipleVisualMedia
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia
import androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.draganddrop.dragAndDropTarget
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draganddrop.DragAndDropEvent
import androidx.compose.ui.draganddrop.DragAndDropTarget
import androidx.compose.ui.draganddrop.toAndroidDragEvent
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import io.beamspeak.core.Attachment
import io.beamspeak.core.FileKind
import io.beamspeak.core.FileState
import io.beamspeak.core.Phone
import io.beamspeak.core.Place
import io.beamspeak.core.Screen
import io.beamspeak.core.fileLimits
import kotlinx.coroutines.delay

/** How large pictures are in messages, at most. */
private const val ROOM = 320f

/** The files of a message. `options` opens what else can be done with it. */
@Composable
fun MessageFiles(files: List<Attachment>, online: Boolean, options: () -> Unit) =
    Column(Modifier.padding(vertical = 4.dp), Arrangement.spacedBy(6.dp)) {
        for (file in files) when {
            file.kind == FileKind.IMAGE && file.glimpse != null -> Picture(file, online, options)
            file.kind == FileKind.IMAGE || file.kind == FileKind.OTHER -> Card(file)
            else -> Media(file, online, options)
        }
    }

/** What is known of a picture so far. Asks for it again when the connection is back. */
@Composable
private fun pictureOf(id: String?, online: Boolean): ImageBitmap? {
    val files = LocalContext.current.app.files
    if (id == null) return null
    val data = files.data(id)
    LaunchedEffect(id, online) {
        if (online && files.picture(id) == null && files.state(id) !is FileState.Gone) files.load(id)
    }
    val picture by produceState(files.picture(id), id, data) { if (data != null) value = files.decode(id, data) }
    return picture
}

/** Has its place before it is there. */
@Composable
private fun Frame(file: Attachment, click: () -> Unit, options: () -> Unit, content: @Composable () -> Unit) {
    val known = file.width > 0u && file.height > 0u
    val (width, height) = if (known) file.width.toFloat() to file.height.toFloat() else 3f to 2f
    val shown = if (known) minOf(ROOM, width, ROOM * width / height) else ROOM
    Box(
        Modifier.widthIn(max = shown.coerceAtLeast(64f).dp).fillMaxWidth().aspectRatio((width / height).coerceIn(0.2f, 5f))
            .clip(Round).background(Plate).combinedClickable(onLongClick = options, onClick = click)
            .semantics { contentDescription = "${file.name}, ${file.about}" },
        Alignment.Center,
    ) { content() }
}

@Composable
private fun Picture(file: Attachment, online: Boolean, options: () -> Unit) {
    val files = LocalContext.current.app.files
    val id = file.glimpse ?: file.id
    val picture = pictureOf(id, online)
    val gone = files.state(id) is FileState.Gone
    Frame(file, { if (gone) files.load(id) else files.viewed = file }, options) {
        if (picture != null) Image(picture, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit)
        else if (gone) Text("Not available any more", color = Muted, style = MaterialTheme.typography.bodySmall)
    }
}

/** A video or sound, which only loads if the user wants to play it. */
@Composable
private fun Media(file: Attachment, online: Boolean, options: () -> Unit) {
    val files = LocalContext.current.app.files
    var wanted by remember(file.id) { mutableStateOf(false) }
    val play = {
        wanted = true
        files.load(file.id)
    }
    val data = files.data(file.id)
    val picture = pictureOf(file.glimpse, online)
    when {
        wanted && data != null -> Player(file, data)
        picture != null -> Frame(file, play, options) {
            Image(picture, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit)
            Box(Modifier.size(48.dp).clip(CircleShape).background(Color(0xa6000000)), Alignment.Center) {
                Sign(Glyph.Play, "Play", Color.White)
            }
        }
    }
    if (picture == null || (wanted && data == null)) Card(file, play.takeIf { picture == null && !(wanted && data != null) })
}

/** Names a file, and tells how it goes with it. */
@Composable
private fun Card(file: Attachment, play: (() -> Unit)? = null) {
    val files = LocalContext.current.app.files
    Row(
        Modifier.widthIn(max = ROOM.dp).fillMaxWidth().clip(Round).background(Plate).border(1.dp, Edge, Round)
            .padding(start = if (play == null) 14.dp else 4.dp, top = 4.dp, bottom = 4.dp, end = 4.dp),
        Arrangement.spacedBy(if (play == null) 12.dp else 4.dp), Alignment.CenterVertically,
    ) {
        if (play == null) Sign(Glyph.File, null)
        else IconButton(play) { Sign(Glyph.Play, "Play ${file.name}", You) }
        About(file, Modifier.weight(1f))
        IconButton({ files.save(file) }) { Sign(Glyph.Download, "Save ${file.name}") }
    }
}

@Composable
private fun About(file: Attachment, modifier: Modifier) = Column(modifier) {
    val state = LocalContext.current.app.files.state(file.id)
    val note = when (state) {
        is FileState.Loading -> "Loading, ${state.percent}%"
        is FileState.Gone -> "Not available any more"
        else -> file.about
    }
    Text(file.name, color = Bright, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
    Text(note, color = Muted, maxLines = 1, style = MaterialTheme.typography.bodySmall)
}

@Composable
private fun Player(file: Attachment, data: ByteArray) {
    var playing by remember(data) { mutableStateOf(true) }
    var failed by remember(data) { mutableStateOf(false) }
    var ready by remember(data) { mutableStateOf(false) }
    var at by remember(data) { mutableStateOf(0f) }
    var shape by remember(data) {
        mutableStateOf(if (file.width > 0u && file.height > 0u) file.width.toFloat() / file.height.toFloat() else 1.5f)
    }
    val player = remember(data) { MediaPlayer() }
    DisposableEffect(player) {
        player.setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build())
        player.setOnPreparedListener {
            ready = true
            it.start()
        }
        player.setOnVideoSizeChangedListener { _, width, height -> if (width > 0 && height > 0) shape = width / height.toFloat() }
        player.setOnCompletionListener {
            playing = false
            at = 0f
            it.seekTo(0)
        }
        player.setOnErrorListener { _, _, _ ->
            failed = true
            true
        }
        runCatching {
            player.setDataSource(Bytes(data))
            player.prepareAsync()
        }.onFailure { failed = true }
        onDispose { player.release() }
    }
    if (failed) {
        Card(file)
        Text("This phone cannot play it, but you can save it.", color = Muted, style = MaterialTheme.typography.bodySmall)
        return
    }
    LaunchedEffect(playing, ready) {
        while (playing && ready) {
            at = player.currentPosition.toFloat()
            delay(200)
        }
    }
    Column(Modifier.widthIn(max = ROOM.dp).clip(Round).background(Plate)) {
        if (file.kind == FileKind.VIDEO) AndroidView(
            { context ->
                TextureView(context).apply { surfaceTextureListener = Canvas(player) }
            },
            Modifier.fillMaxWidth().aspectRatio(shape.coerceIn(0.5f, 5f)),
        )
        Row(Modifier.padding(end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton({
                playing = !playing
                if (playing) player.start() else player.pause()
            }, enabled = ready) {
                Sign(if (playing) Glyph.Pause else Glyph.Play, if (playing) "Pause" else "Play", You)
            }
            Slider(
                at, {
                    at = it
                    player.seekTo(it.toInt())
                },
                Modifier.weight(1f).semantics { contentDescription = "Position in ${file.name}" }, enabled = ready,
                valueRange = 0f..(if (ready) player.duration else 1).coerceAtLeast(1).toFloat(),
            )
            val files = LocalContext.current.app.files
            IconButton({ files.save(file) }) { Sign(Glyph.Download, "Save ${file.name}") }
        }
    }
}

/** Where a video is drawn. The player may be gone before it. */
private class Canvas(private val player: MediaPlayer) : TextureView.SurfaceTextureListener {
    private var surface: Surface? = null

    override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) {
        surface = Surface(texture).also { runCatching { player.setSurface(it) } }
    }

    override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
        runCatching { player.setSurface(null) }
        surface?.release()
        return true
    }

    override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) {}

    override fun onSurfaceTextureUpdated(texture: SurfaceTexture) {}
}

/** Shows a picture as large as there is room, at first only its preview. */
@Composable
fun Viewer(file: Attachment, online: Boolean, close: () -> Unit) = Dialog(
    close, DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
) {
    val files = LocalContext.current.app.files
    val sharp = pictureOf(file.id, online)
    val picture = sharp ?: pictureOf(file.glimpse, online)
    var zoom by remember { mutableStateOf(1f) }
    var shift by remember { mutableStateOf(Offset.Zero) }
    val gesture = rememberTransformableState { change, pan, _ ->
        zoom = (zoom * change).coerceIn(1f, 8f)
        shift = if (zoom == 1f) Offset.Zero else shift + pan
    }
    Column(Modifier.fillMaxSize().background(Color.Black).safeDrawingPadding()) {
        Box(
            Modifier.weight(1f).fillMaxWidth().clipToBounds().transformable(gesture).pointerInput(Unit) {
                detectTapGestures(onDoubleTap = {
                    zoom = if (zoom > 1f) 1f else 3f
                    shift = Offset.Zero
                })
            },
        ) {
            if (picture != null) Image(
                picture, file.name,
                Modifier.fillMaxSize().graphicsLayer {
                    val (x, y) = size.width * (zoom - 1) / 2 to size.height * (zoom - 1) / 2
                    shift = Offset(shift.x.coerceIn(-x, x), shift.y.coerceIn(-y, y))
                    scaleX = zoom
                    scaleY = zoom
                    translationX = shift.x
                    translationY = shift.y
                },
                contentScale = ContentScale.Fit,
            )
        }
        Row(Modifier.fillMaxWidth().padding(16.dp, 8.dp, 4.dp, 8.dp), verticalAlignment = Alignment.CenterVertically) {
            About(file, Modifier.weight(1f))
            IconButton({ files.save(file) }) { Sign(Glyph.Download, "Save", Bright) }
            IconButton(close) { Sign(Glyph.Close, "Close", Bright) }
        }
    }
}

/** Asks where to put what the user wants to save, once it is there. */
@Composable
fun Saver() {
    val files = LocalContext.current.app.files
    val asks = rememberLauncherForActivityResult(StartActivityForResult()) { files.write(it.data?.data) }
    val file = files.saving ?: return
    val here = files.data(file.id) != null
    LaunchedEffect(file.id, here) {
        val type = file.mediaType.ifEmpty { "application/octet-stream" }
        val ask = Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType(type)
            .putExtra(Intent.EXTRA_TITLE, file.name)
        // The activity may be a new one, while the system still asks.
        if (!here || files.asked) return@LaunchedEffect
        files.asked = true
        runCatching { asks.launch(ask) }.onFailure { files.write(null) }
    }
}

/** Lets the user choose files for the next message. */
@Composable
fun AttachButton(place: Place) {
    val context = LocalContext.current
    val files = context.app.files
    val pictures = rememberLauncherForActivityResult(PickMultipleVisualMedia(fileLimits().files.toInt())) {
        files.attach(place, it)
    }
    val documents = rememberLauncherForActivityResult(OpenMultipleDocuments()) { files.attach(place, it) }
    var open by remember { mutableStateOf(false) }
    Box {
        IconButton({ open = true }) { Sign(Glyph.Paperclip, "Add files") }
        val options = buildList {
            add("Photos and videos" to { pictures.launch(PickVisualMediaRequest(PickVisualMedia.ImageAndVideo)) })
            add("Files" to { documents.launch(arrayOf("*/*")) })
            if (open && Files.canPaste(context)) add("Paste picture" to { files.attach(place, Files.pasted(context)) })
        }
        Options(open, { open = false }, options)
    }
}

/** Takes files that are dropped from other apps. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun dropped(files: Files, place: Place, allowed: Boolean): Modifier {
    val activity = LocalActivity.current
    var over by remember { mutableStateOf(false) }
    val target = remember(place, activity) {
        object : DragAndDropTarget {
            override fun onEntered(event: DragAndDropEvent) { over = true }
            override fun onExited(event: DragAndDropEvent) { over = false }
            override fun onEnded(event: DragAndDropEvent) { over = false }

            override fun onDrop(event: DragAndDropEvent): Boolean {
                val drop = event.toAndroidDragEvent()
                activity?.requestDragAndDropPermissions(drop)
                val uris = drop.clipData?.uris().orEmpty()
                files.attach(place, uris)
                return uris.isNotEmpty()
            }
        }
    }
    if (!allowed) return Modifier
    val mark = if (over) Modifier.border(2.dp, System, Round) else Modifier
    return mark.dragAndDropTarget({ true }, target)
}

/** What goes along with the next message, and what is on its way. */
@Composable
fun Outgoing(screen: Screen, phone: Phone) {
    val files = LocalContext.current.app.files
    val attached = files.attached(screen.place)
    if (files.problem.isNotEmpty()) {
        Text(files.problem, Modifier.padding(16.dp, 4.dp), Failed, style = MaterialTheme.typography.bodySmall)
    }
    if (attached.isEmpty() && screen.sending.isEmpty()) return
    Row(
        Modifier.horizontalScroll(rememberScrollState()).padding(12.dp, 6.dp), Arrangement.spacedBy(8.dp),
        Alignment.CenterVertically,
    ) {
        for (sending in screen.sending) Chip(null, sending.name, "Sending, ${sending.percent}%", "Do not send ${sending.name}") {
            phone.cancelSending(screen.place, sending.id)
        }
        for (item in attached) {
            val note = if (item.content == null) "Reading" else ""
            Chip(item.picture, item.name, note, "Remove ${item.name}") { attached.remove(item) }
        }
    }
}

@Composable
private fun Chip(picture: ImageBitmap?, name: String, note: String, label: String, remove: () -> Unit) = Row(
    Modifier.clip(Round).background(Plate).border(1.dp, Edge, Round).padding(start = 8.dp),
    Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
) {
    if (picture != null) Image(picture, null, Modifier.size(36.dp).clip(Round), contentScale = ContentScale.Crop)
    else Sign(Glyph.File, null)
    Column(Modifier.widthIn(max = 140.dp)) {
        Text(name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.bodySmall)
        if (note.isNotEmpty()) Text(note, color = Muted, style = MaterialTheme.typography.labelSmall)
    }
    Box(Modifier.size(48.dp).clickable(onClickLabel = label, onClick = remove), Alignment.Center) {
        Sign(Glyph.Close, label, size = 16.dp)
    }
}
